#include "debug/native_protocol.hpp"

#include <array>
#include <chrono>
#include <cstdint>
#include <initializer_list>
#include <random>
#include <span>
#include <vector>

#include "board/identity.hpp"
#include "chip/watchdog.hpp"
#include "simulator/running_probe.hpp"
#include "simulator/tap_chain.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using namespace std::chrono_literals;
using board::Identity;
using debug::NativeProtocol;
using simulator::DebugPortTap;
using simulator::RunningProbe;
using simulator::TapChain;

namespace {

using Bytes = std::vector<std::uint8_t>;

enum Command : std::uint8_t {
  kInfo = 1,
  kSetClock = 2,
  kConnect = 3,
  kDisconnect = 4,
  kSequence = 5,
  kTransfer = 6,
  kSetReset = 7,
  kReadVoltage = 8,
};

// Statuses.
constexpr std::uint8_t kOk = 0;
constexpr std::uint8_t kUnknownCommand = 1;
constexpr std::uint8_t kMalformed = 2;
constexpr std::uint8_t kNotConnected = 4;
constexpr std::uint8_t kInternal = 5;

/// A probe with nothing or a scan chain on its cable, and its side of the protocol.
class Bench {
 public:
  struct Answer {
    std::uint8_t status;
    Bytes payload;

    bool operator==(const Answer&) const = default;
  };

  explicit Bench(TapChain* chain = nullptr) : probe{chain} {}

  Bytes send_frame(const Bytes& frame) {
    std::array<std::uint8_t, NativeProtocol::kMaxFrame> response{};
    const auto answer = std::span{response}.first(protocol.handle(frame, response));
    return {answer.begin(), answer.end()};
  }

  /// Sends a request and checks the answer's header.
  Answer send(std::uint8_t command, const Bytes& payload = {}) {
    ++tag;
    const Bytes answer = send_frame(frame(command, payload));
    REQUIRE(answer.size() >= NativeProtocol::kHeaderLength);
    const Bytes header(answer.begin(), answer.begin() + 8);
    const Bytes content(answer.begin() + 8, answer.end());
    CHECK(header == Bytes{1, command, answer[2], 0, tag, 0,
                          static_cast<std::uint8_t>(content.size()),
                          static_cast<std::uint8_t>(content.size() >> 8)});
    return {.status = answer[2], .payload = content};
  }

  [[nodiscard]] Bytes frame(std::uint8_t command, const Bytes& payload) const {
    Bytes frame{1,
                command,
                0,
                0,
                tag,
                0,
                static_cast<std::uint8_t>(payload.size()),
                static_cast<std::uint8_t>(payload.size() >> 8)};
    frame.insert(frame.end(), payload.begin(), payload.end());
    return frame;
  }

  RunningProbe probe;
  debug::Cable cable;
  debug::Session session{cable};
  board::TargetSupply supply;
  NativeProtocol protocol{session, supply};
  std::uint8_t tag = 0;
};

const Bench::Answer kDone{.status = kOk, .payload = {}};
const Bench::Answer kRefused{.status = kMalformed, .payload = {}};

}  // namespace

TEST_CASE("the native protocol says what the probe can do") {
  Bench bench;
  CHECK(bench.send(kInfo) ==
        Bench::Answer{.status = kOk,
                      .payload = {Identity::kVersionMajor, Identity::kVersionMinor,
                                  Identity::kVersionPatch, 0, 0x1F, 0, 0, 0, 0x00, 0x08}});
}

TEST_CASE("the native protocol opens and ends sessions on either wire") {
  Bench bench;
  CHECK(bench.send(kConnect, {1}) == kDone);
  CHECK(bench.session.wire() == debug::Wire::Swd);
  CHECK(bench.send(kConnect, {2}) == kDone);
  CHECK(bench.session.wire() == debug::Wire::Jtag);
  CHECK(bench.send(kConnect, {3}) == kRefused);
  CHECK(bench.session.wire() == debug::Wire::Jtag);
  CHECK(bench.send(kDisconnect) == kDone);
  CHECK_FALSE(bench.probe.model.drives_target());
}

TEST_CASE("the native protocol answers with the clock it comes to") {
  Bench bench;
  const Bytes five_megahertz{0x40, 0x4B, 0x4C, 0x00};
  // Without a session, as SWD would: 72 MHz divided by 16.
  const Bench::Answer result{.status = kOk, .payload = {0x20, 0xAA, 0x44, 0x00}};
  CHECK(bench.send(kSetClock, five_megahertz) == result);
  bench.send(kConnect, {1});
  CHECK(bench.send(kSetClock, five_megahertz) == result);
  bench.send(kConnect, {2});
  CHECK(bench.send(kSetClock, five_megahertz) == result);
}

TEST_CASE("native sequences go out on the wire") {
  Bench bench;
  CHECK(bench.send(kSequence, {8, 0, 0xFF}).status == kNotConnected);
  bench.send(kConnect, {1});
  CHECK(bench.send(kSequence, {9, 0, 0xFF, 0x01}) == kDone);
  CHECK(bench.probe.model.target_clocks() == 9);
  CHECK(bench.send(kSequence, {0, 0}) == kRefused);
  CHECK(bench.send(kSequence, {9, 0, 0xFF}) == kRefused);
  CHECK(bench.send(kSequence, {8, 0, 0xFF, 0x01}) == kRefused);
  CHECK(bench.probe.model.target_clocks() == 9);
}

TEST_CASE("native transfers reach the target") {
  DebugPortTap arm;
  arm.memory = {{0, 0x1111'1111}, {4, 0x2222'2222}};
  TapChain chain{arm};
  Bench bench{&chain};
  bench.send(kConnect, {2});
  bench.send(kSequence, {6, 0, 0b01'1111});
  // Clears the address register, then reads two words of memory through the data register.
  CHECK(bench.send(kTransfer, {3, 0, 0x05, 0, 0, 0, 0, 0x0F, 0x0F}) ==
        Bench::Answer{.status = kOk,
                      .payload = {3, 0, 1, 2, 0, 0x11, 0x11, 0x11, 0x11, 0x22, 0x22, 0x22, 0x22}});
}

TEST_CASE("a native transfer reaches a target that has reset its TAPs since the last one") {
  DebugPortTap arm;
  TapChain chain{arm};
  Bench bench{&chain};
  bench.send(kConnect, {2});
  bench.send(kSequence, {6, 0, 0b01'1111});
  const Bytes read_control{1, 0, 0x06};
  const auto before = bench.send(kTransfer, read_control);
  CHECK(before.payload.size() == 9);
  // Now the TAP has forgotten the instruction that this very access needs.
  chain.reset();
  CHECK(bench.send(kTransfer, read_control) == before);
}

TEST_CASE("a native transfer without a target says so in its result") {
  Bench bench;
  CHECK(bench.send(kTransfer, {1, 0, 0x02}).status == kNotConnected);
  bench.send(kConnect, {1});
  CHECK(bench.send(kTransfer, {1, 0, 0x02}) ==
        Bench::Answer{.status = kOk, .payload = {0, 0, 7, 0, 0}});
  CHECK(bench.send(kTransfer, {0, 0}) == Bench::Answer{.status = kOk, .payload = {0, 0, 1, 0, 0}});
}

TEST_CASE("a native transfer is refused whole") {
  Bench bench;
  bench.send(kConnect, {1});
  const auto clocks = bench.probe.model.target_clocks();
  // An operation missing, a value cut short, a bit without a meaning, and a byte too many.
  CHECK(bench.send(kTransfer, {2, 0, 0x02}) == kRefused);
  CHECK(bench.send(kTransfer, {2, 0, 0x02, 0x00, 1, 2, 3}) == kRefused);
  CHECK(bench.send(kTransfer, {2, 0, 0x02, 0x12}) == kRefused);
  CHECK(bench.send(kTransfer, {1, 0, 0x02, 0x02}) == kRefused);

  // One read more than fits in an answer.
  constexpr std::size_t kMostReads = (NativeProtocol::kMaxFrame - 8 - 5) / 4;
  Bytes reads{static_cast<std::uint8_t>(kMostReads + 1),
              static_cast<std::uint8_t>((kMostReads + 1) >> 8)};
  reads.insert(reads.end(), kMostReads + 1, 0x02);
  CHECK(bench.send(kTransfer, reads) == kRefused);
  CHECK(bench.probe.model.target_clocks() == clocks);

  reads[0] = static_cast<std::uint8_t>(kMostReads);
  reads[1] = static_cast<std::uint8_t>(kMostReads >> 8);
  reads.pop_back();
  CHECK(bench.send(kTransfer, reads).status == kOk);
}

TEST_CASE("the longest native sequence at the slowest clock keeps the watchdog fed") {
  for (const std::uint8_t wire : {std::uint8_t{1}, std::uint8_t{2}}) {
    CAPTURE(wire);
    Bench bench;
    CHECK(bench.send(kConnect, {wire}) == kDone);
    CHECK(bench.send(kSetClock, {0xE8, 0x03, 0, 0}).status == kOk);
    const auto clocks = bench.probe.model.target_clocks();
    constexpr std::size_t kBytes = NativeProtocol::kMaxFrame - NativeProtocol::kHeaderLength - 2;
    constexpr std::size_t kBits = (8 * kBytes) - 3;
    Bytes payload(2 + kBytes, 0x55);
    payload[0] = static_cast<std::uint8_t>(kBits & 0xFF);
    payload[1] = static_cast<std::uint8_t>(kBits >> 8);
    CHECK(bench.send(kSequence, payload) == kDone);
    CHECK(bench.probe.model.target_clocks() - clocks == kBits);
  }
}

TEST_CASE("the native protocol pulls the reset line and measures the supply") {
  Bench bench;
  CHECK(bench.send(kSetReset, {1}) == kDone);
  CHECK(bench.probe.model.holds_target_reset());
  CHECK(bench.send(kSetReset, {2}) == kRefused);
  CHECK(bench.send(kSetReset, {0}) == kDone);
  CHECK_FALSE(bench.probe.model.holds_target_reset());

  CHECK(bench.send(kSetReset, {1}) == kDone);
  CHECK(bench.send(kConnect, {1}) == kDone);
  CHECK(bench.probe.model.holds_target_reset());
  CHECK(bench.send(kDisconnect) == kDone);
  CHECK_FALSE(bench.probe.model.holds_target_reset());

  bench.probe.model.set_target_supply(1'800);
  chip::CycleClock::wait(50ms);
  const auto answer = bench.send(kReadVoltage);
  REQUIRE(answer.payload.size() == 2);
  const int millivolts = answer.payload[0] | (answer.payload[1] << 8);
  CHECK(millivolts > 1'780);
  CHECK(millivolts < 1'820);

  // Not 0 V, which would be a target without power.
  bench.probe.model.break_adc();
  CHECK(bench.send(kReadVoltage) == Bench::Answer{.status = kInternal, .payload = {}});
}

TEST_CASE("a native frame that is not whole is refused by name, or ignored if it has none") {
  Bench bench;
  CHECK(bench.send(0) == Bench::Answer{.status = kUnknownCommand, .payload = {}});
  CHECK(bench.send(9) == Bench::Answer{.status = kUnknownCommand, .payload = {}});
  CHECK(bench.send(kInfo, {0}) == kRefused);

  const Bytes whole = bench.frame(kSetClock, {1, 2, 3, 4});
  Bytes cut = whole;
  cut.pop_back();
  CHECK(bench.send_frame(cut)[2] == kMalformed);
  Bytes other_version = whole;
  other_version[0] = 2;
  CHECK(bench.send_frame(other_version).empty());
  Bytes flags = whole;
  flags[3] = 1;
  CHECK(bench.send_frame(flags)[2] == kMalformed);
  CHECK(bench.send_frame({1, 1, 0, 0, 0, 0, 0}).empty());
  CHECK(bench.send_frame({}).empty());
}

TEST_CASE("random native frames break nothing") {
  for (const std::uint32_t seed : {1U, 2U}) {
    CAPTURE(seed);
    std::mt19937 random{seed};
    const auto below = [&](std::size_t limit) { return random() % limit; };
    DebugPortTap arm;
    TapChain chain{arm};
    Bench bench{&chain};
    for (int round = 0; round < 1'000; ++round) {
      CAPTURE(round);
      if (below(4) == 0) {
        bench.send(kConnect, {static_cast<std::uint8_t>(1 + below(2))});
      }
      Bytes payload(below(8) == 0 ? below(NativeProtocol::kMaxFrame - 8) : below(24));
      for (std::uint8_t& byte : payload) {
        byte = static_cast<std::uint8_t>(below(4) == 0 ? random() : below(16));
      }
      const auto answer = bench.send(static_cast<std::uint8_t>(below(10)), payload);
      CHECK(answer.payload.size() <= NativeProtocol::kMaxFrame - 8);
    }
  }
}
