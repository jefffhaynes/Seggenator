#include "debug/dap.hpp"

#include <algorithm>
#include <array>
#include <chrono>
#include <cstdint>
#include <initializer_list>
#include <random>
#include <span>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include "board/identity.hpp"
#include "chip/watchdog.hpp"
#include "simulator/running_probe.hpp"
#include "simulator/scripted_target.hpp"
#include "simulator/tap_chain.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using namespace std::chrono_literals;
using debug::Dap;
using simulator::DebugPortTap;
using simulator::PlainTap;
using simulator::RunningProbe;
using simulator::TapChain;

namespace {

using Bytes = std::vector<std::uint8_t>;

/// A probe with nothing or a target on its cable, and its CMSIS-DAP side.
class Bench {
 public:
  explicit Bench(TapChain* chain = nullptr) : probe{chain} {}
  explicit Bench(simulator::ScriptedTarget* target) : probe{target} {}

  Bytes send(const Bytes& request) {
    std::array<std::uint8_t, Dap::kPacketSize> response{};
    last = dap.handle(request, std::span{response}.first(packet_size));
    const auto answer = std::span{response}.first(last.length);
    return {answer.begin(), answer.end()};
  }

  std::size_t packet_size = Dap::kPacketSize;
  RunningProbe probe;
  debug::Cable cable;
  debug::Session session{cable};
  debug::Trace trace;
  board::TargetSupply supply;
  board::StatusLed status_led;
  Dap dap{session,
          trace,
          supply,
          status_led,
          "0123456789ABCDEF01234567",
          {.cause = chip::ResetCause::Watchdog,
           .fault = {.kind = chip::FaultKind::Exception, .address = 0x1234, .detail = 5}}};
  Dap::Reply last{};
};

/// Puts packets together.
class Packet {
 public:
  /// The answer to `DAP_Info` for a text.
  static Bytes text_answer(std::string_view text) {
    Bytes bytes{0x00, static_cast<std::uint8_t>(text.size() + 1)};
    bytes.insert(bytes.end(), text.begin(), text.end());
    bytes.push_back(0);
    return bytes;
  }

  static Bytes joined(std::initializer_list<Bytes> parts) {
    Bytes bytes;
    for (const Bytes& part : parts) {
      bytes.insert(bytes.end(), part.begin(), part.end());
    }
    return bytes;
  }
};

const Bytes kConnectSwd{0x02, 0x01};
const Bytes kConnectJtag{0x02, 0x02};
/// `DAP_SWJ_Sequence`: from anywhere to Run-Test/Idle.
const Bytes kResetTaps{0x12, 0x06, 0b01'1111};
const Bytes kUnderstoodNothing{0xFF};

}  // namespace

TEST_CASE("the probe introduces itself") {
  Bench bench;
  CHECK(bench.send({0x00, 0x01}) == Packet::text_answer("dseg"));
  CHECK(bench.send({0x00, 0x02}) == Packet::text_answer("probe-hs CMSIS-DAP"));
  CHECK(bench.send({0x00, 0x03}) == Packet::text_answer("0123456789ABCDEF01234567"));
  CHECK(bench.send({0x00, 0x04}) == Packet::text_answer("2.1.1"));
  CHECK(bench.send({0x00, 0x09}) == Packet::text_answer(board::Identity::kVersion));
  CHECK(bench.send({0x00, 0xF0}) == Bytes{0x00, 0x01, 0x57});
  CHECK(bench.send({0x00, 0xFD}) == Bytes{0x00, 0x04, 0x00, 0x20, 0x00, 0x00});
  CHECK(bench.send({0x00, 0xFE}) == Bytes{0x00, 0x01, 0x04});
  CHECK(bench.send({0x00, 0xFF}) == Bytes{0x00, 0x02, 0x00, 0x02});
  CHECK(bench.send({0x00, 0x77}) == Bytes{0x00, 0x00});
}

TEST_CASE("the packet size is the room that the connection has for an answer") {
  Bench bench;
  bench.packet_size = 64;
  CHECK(bench.send({0x00, 0xFF}) == Bytes{0x00, 0x02, 0x40, 0x00});
  // The answer to a block of 16 words would take 68 bytes.
  bench.send(kConnectSwd);
  CHECK(bench.send({0x06, 0x00, 0x10, 0x00, 0x0F}) == Bytes{0x06, 0x00, 0x00, 0xFF});
}

TEST_CASE("connecting drives the target and disconnecting lets go") {
  Bench bench;
  CHECK(bench.send(kConnectSwd) == Bytes{0x02, 0x01});
  CHECK(bench.probe.model.drives_target());
  CHECK(bench.send({0x03}) == Bytes{0x03, 0x00});
  CHECK_FALSE(bench.probe.model.drives_target());
}

TEST_CASE("a port the probe does not have fails to connect and ends the session") {
  Bench bench;
  bench.send(kConnectSwd);
  CHECK(bench.send({0x02, 0x03}) == Bytes{0x02, 0x00});
  CHECK_FALSE(bench.probe.model.drives_target());
}

TEST_CASE("transfers without a session or without a target report no response") {
  Bench bench;
  const Bytes read_idcode{0x05, 0x00, 0x01, 0x02};
  CHECK(bench.send(read_idcode) == Bytes{0x05, 0x00, 0x07});
  bench.send(kConnectSwd);
  CHECK(bench.send(read_idcode) == Bytes{0x05, 0x00, 0x07});
}

TEST_CASE("a truncated command is refused before it does anything") {
  Bench bench;
  bench.send(kConnectSwd);
  const auto clocks = bench.probe.model.target_clocks();
  // Two transfers announced and one there; a sequence of 16 bits with 8 of them there; a block
  // write of two words with one there.
  CHECK(bench.send({0x05, 0x00, 0x02, 0x02}) == kUnderstoodNothing);
  CHECK(bench.send({0x12, 0x10, 0xFF}) == kUnderstoodNothing);
  CHECK(bench.send({0x06, 0x00, 0x02, 0x00, 0x0D, 1, 2, 3, 4}) == kUnderstoodNothing);
  CHECK(bench.send({0x1D, 0x02, 0x08, 0xFF, 0x08}) == kUnderstoodNothing);
  CHECK(bench.send({0x04, 0x01, 0x02}) == kUnderstoodNothing);
  CHECK(bench.probe.model.target_clocks() == clocks);
}

TEST_CASE("a block that would not fit in the answer is refused before it does anything") {
  Bench bench;
  bench.send(kConnectSwd);
  const auto clocks = bench.probe.model.target_clocks();
  CHECK(bench.send({0x06, 0x00, 0x80, 0x00, 0x0F}) == Bytes{0x06, 0x00, 0x00, 0xFF});
  CHECK(bench.probe.model.target_clocks() == clocks);
}

TEST_CASE("an unknown command gets the answer the standard asks for") {
  Bench bench;
  CHECK(bench.send({0x60, 1, 2, 3}) == kUnderstoodNothing);
  CHECK(bench.send({}) == Bytes{});
}

TEST_CASE("aborting a transfer has no answer") {
  Bench bench;
  CHECK(bench.send({0x07}) == Bytes{});
}

TEST_CASE("several commands in one packet run in order") {
  Bench bench;
  CHECK(bench.send(Packet::joined({{0x7F, 0x03}, kConnectSwd, {0x12, 0x08, 0xFF}, {0x03}})) ==
        Bytes{0x7F, 0x03, 0x02, 0x01, 0x12, 0x00, 0x03, 0x00});
  CHECK(bench.probe.model.target_clocks() == 8);
}

TEST_CASE("a packet of commands stops where the packet or the answer ends") {
  Bench bench;
  CHECK(bench.send({0x7F, 0x05, 0x03}) == Bytes{0x7F, 0x01, 0x03, 0x00});

  Bytes many{0x7F, 0xFF};
  for (int command = 0; command < 255; ++command) {
    many.push_back(0x00);
    many.push_back(0x03);
  }
  const Bytes answer = bench.send(many);
  CHECK(answer.size() <= Dap::kPacketSize);
  CHECK(answer[1] == 18);
}

TEST_CASE("a packet of commands cannot hold another") {
  Bench bench;
  CHECK(bench.send({0x7F, 0x02, 0x7F, 0x01, 0x03}) == Bytes{0x7F, 0x01, 0xFF});
  // And the refusal leaves the next packet alone.
  CHECK(bench.send({0x7F, 0x01, 0x03}) == Bytes{0x7F, 0x01, 0x03, 0x00});
}

TEST_CASE("the pins follow the host, and reset is open-drain with 0 meaning pulled") {
  Bench bench;
  bench.probe.model.set_target_supply(1'800);
  bench.send(kConnectSwd);
  constexpr std::uint8_t kReset = 0x80;
  // The probe sees the reset line through a filter, so give it 20 ms, which is 0x4E20 us.
  const Bytes pull{0x10, 0x00, kReset, 0x20, 0x4E, 0, 0};
  const Bytes release{0x10, kReset, kReset, 0x20, 0x4E, 0, 0};
  CHECK((bench.send(pull)[1] & kReset) == 0);
  CHECK((bench.send(release)[1] & kReset) != 0);
  // Clock low, data low.
  CHECK((bench.send({0x10, 0x00, 0x03, 0, 0, 0, 0})[1] & 0x03) == 0x00);
  CHECK((bench.send({0x10, 0x01, 0x03, 0, 0, 0, 0})[1] & 0x03) == 0x01);
}

TEST_CASE("a wait for the pins ends as soon as they are where the host wants them") {
  Bench bench;
  bench.probe.model.set_target_supply(1'800);
  bench.send(kConnectSwd);
  chip::CycleClock::wait(50ms);
  constexpr std::uint8_t kReset = 0x80;
  // Each of these allows a second.
  const auto milliseconds = [&](std::uint8_t levels, std::uint8_t chosen) {
    const auto start = bench.probe.model.now();
    const std::uint8_t pins = bench.send({0x10, levels, chosen, 0x40, 0x42, 0x0F, 0})[1];
    CHECK((pins & chosen & 0x83) == (levels & chosen & 0x83));
    return (bench.probe.model.now() - start) / (chip::ClockTree::kHclkHz / 1'000);
  };
  // The filter in front of the reset line's converter takes a few milliseconds.
  CHECK(milliseconds(0x00, kReset) < 10);
  CHECK(milliseconds(kReset, kReset) < 10);
  CHECK(milliseconds(0x00, 0x03) == 0);
  CHECK(milliseconds(0x03, 0x03) == 0);
  // Nor does it wait for TDI, which is not the session's to set in SWD, or for no pin at all.
  CHECK(milliseconds(0x00, 0x04) == 0);
  CHECK(milliseconds(0x00, 0x00) == 0);
}

TEST_CASE("without a session the host sets nRESET and no other pin") {
  Bench bench;
  const std::uint8_t before = bench.send({0x10, 0x00, 0x00, 0, 0, 0, 0})[1];
  const auto start = bench.probe.model.now();
  // It asks for the opposite of what they are, and allows a second for it.
  const auto levels = static_cast<std::uint8_t>(~before);
  CHECK(bench.send({0x10, levels, 0x27, 0x40, 0x42, 0x0F, 0})[1] == before);
  CHECK(bench.probe.model.now() - start < chip::ClockTree::kHclkHz / 1'000);
  CHECK_FALSE(bench.probe.model.drives_target());
}

TEST_CASE("the end of a session lets go of the target's reset, and its start does not") {
  Bench bench;
  const Bytes pull{0x10, 0x00, 0x80, 0, 0, 0, 0};
  for (const Bytes& connect : {kConnectSwd, kConnectJtag}) {
    // Connecting under reset: pull first, then connect.
    bench.send(pull);
    CHECK(bench.probe.model.holds_target_reset());
    bench.send(connect);
    CHECK(bench.probe.model.holds_target_reset());
    bench.send({0x03});
    CHECK_FALSE(bench.probe.model.holds_target_reset());
    CHECK_FALSE(bench.probe.model.drives_target());
  }
}

TEST_CASE("the host can have the target reset") {
  Bench bench;
  CHECK(bench.send({0x0A}) == Bytes{0x0A, 0x00, 0x00});
  CHECK_FALSE(bench.probe.model.holds_target_reset());
  constexpr std::uint64_t kMillisecond = chip::ClockTree::kHclkHz / 1'000;
  CHECK(bench.probe.model.last_target_reset() >= 20 * kMillisecond);
  CHECK(bench.probe.model.last_target_reset() < 22 * kMillisecond);
}

TEST_CASE("the target's power goes off in the middle of a command") {
  Bench bench;
  REQUIRE(bench.send({0x80, 0x01})[1] == 0x00);
  bench.probe.model.set_shorted(true);
  // A delay of 20 ms, which is 0x4E20 us.
  bench.send({0x09, 0x20, 0x4E});
  CHECK_FALSE(bench.supply.is_on());
}

TEST_CASE("only 0 and 1 switch the target's power") {
  Bench bench;
  CHECK(bench.send({0x80, 0x02})[1] == 0xFF);
  CHECK_FALSE(bench.supply.is_on());
  REQUIRE(bench.send({0x80, 0x01})[1] == 0x00);
  CHECK(bench.send({0x80, 0xFF})[1] == 0xFF);
  CHECK(bench.supply.is_on());
  CHECK(bench.send({0x80, 0x00})[1] == 0x00);
  CHECK_FALSE(bench.supply.is_on());
}

TEST_CASE("the pins are JTAG's in a JTAG session") {
  Bench bench;
  CHECK(bench.send(kConnectJtag) == Bytes{0x02, 0x02});
  constexpr std::uint8_t kClock = 0x01;
  constexpr std::uint8_t kModeSelect = 0x02;
  constexpr std::uint8_t kDataOut = 0x04;
  constexpr std::uint8_t kReset = 0x20;
  constexpr std::uint8_t kAll = kClock | kModeSelect | kDataOut | kReset;
  for (const std::uint8_t levels : {kClock, kModeSelect, kDataOut, kReset, kAll, std::uint8_t{0}}) {
    CAPTURE(levels);
    CHECK((bench.send({0x10, levels, kAll, 0, 0, 0, 0})[1] & kAll) == levels);
  }
}

TEST_CASE("transfers reach the device they name on the scan chain") {
  PlainTap other{5, 0x1234'5677};
  DebugPortTap arm;
  arm.memory = {{0x100, 0x1111'1111}, {0x104, 0x2222'2222}, {0x108, 0x3333'3333}};
  TapChain chain{other, arm};
  Bench bench{&chain};
  bench.send(kConnectJtag);
  CHECK(bench.send({0x15, 0x02, 0x05, 0x04}) == Bytes{0x15, 0x00});
  CHECK(bench.send(kResetTaps) == Bytes{0x12, 0x00});

  // Write TAR, read the data register twice, write SELECT and read it back.
  CHECK(bench.send(
            {0x05, 0x01, 0x05, 0x05, 0x00, 0x01, 0, 0, 0x0F, 0x0F, 0x08, 0xF0, 0, 0, 0, 0x0A}) ==
        Bytes{0x05, 0x05, 0x01, 0x11, 0x11, 0x11, 0x11, 0x22, 0x22, 0x22, 0x22, 0xF0, 0, 0, 0});
  CHECK(arm.select == 0xF0);
  // A block carries on where that stopped, with the target busy at first.
  arm.wait_for(3);
  CHECK(bench.send({0x06, 0x01, 0x01, 0x00, 0x0F}) ==
        Bytes{0x06, 0x01, 0x00, 0x01, 0x33, 0x33, 0x33, 0x33});
  CHECK(bench.send({0x06, 0x01, 0x02, 0x00, 0x0D, 1, 0, 0, 0, 2, 0, 0, 0}) ==
        Bytes{0x06, 0x02, 0x00, 0x01});
  CHECK(arm.memory.at(0x10C) == 1);
  CHECK(arm.memory.at(0x110) == 2);
  CHECK(bench.send({0x08, 0x01, 0x1E, 0, 0, 0}) == Bytes{0x08, 0x00});
  CHECK(arm.aborts == std::vector<std::uint32_t>{0x1E});
}

TEST_CASE("a read over JTAG can wait for a value") {
  DebugPortTap arm;
  arm.memory = {{0, 1}, {4, 2}, {8, 0x13}};
  TapChain chain{arm};
  Bench bench{&chain};
  bench.send(kConnectJtag);
  bench.send(kResetTaps);
  // Eight repeats, a mask of 0xF, and the value 3.
  bench.send({0x04, 0x00, 0x00, 0x00, 0x08, 0x00});
  CHECK(bench.send({0x05, 0x00, 0x02, 0x20, 0x0F, 0, 0, 0, 0x1F, 3, 0, 0, 0}) ==
        Bytes{0x05, 0x02, 0x01});
}

TEST_CASE("a value that never comes is an access that went well and a mismatch") {
  DebugPortTap arm;
  TapChain chain{arm};
  Bench bench{&chain};
  bench.send(kConnectJtag);
  bench.send(kResetTaps);
  bench.send({0x04, 0x00, 0x00, 0x00, 0x02, 0x00});
  // A mask of 0xF and the value 3, where there is 0.
  CHECK(bench.send({0x05, 0x00, 0x02, 0x20, 0x0F, 0, 0, 0, 0x1F, 3, 0, 0, 0}) ==
        Bytes{0x05, 0x01, 0x11});
}

TEST_CASE("the bit for the match mask means nothing in a read") {
  DebugPortTap arm;
  arm.memory = {{0, 0x1111'1111}};
  TapChain chain{arm};
  Bench bench{&chain};
  bench.send(kConnectJtag);
  bench.send(kResetTaps);
  CHECK(bench.send({0x05, 0x00, 0x01, 0x2F}) == Bytes{0x05, 0x01, 0x01, 0x11, 0x11, 0x11, 0x11});
}

TEST_CASE("a clock of 0 Hz is refused and changes nothing") {
  Bench bench;
  bench.send(kConnectSwd);
  const auto run = [&] {
    const auto start = bench.probe.model.now();
    bench.send({0x12, 0x40, 1, 2, 3, 4, 5, 6, 7, 8});
    return bench.probe.model.now() - start;
  };
  const auto before = run();
  CHECK(bench.send({0x11, 0, 0, 0, 0}) == Bytes{0x11, 0xFF});
  CHECK(run() == before);
}

TEST_CASE("a write that fails after it was taken fails the transfer") {
  // The target takes a write to an access port before it carries it out. Only the next access
  // says how that went, so a transfer that ends with one makes another access.
  const std::string taken =
      "........"
      "."
      "100"
      "." +
      std::string(33, '.');
  const std::string fault =
      "........"
      "."
      "001"
      ".";
  const std::string fine =
      "........"
      "."
      "100" +
      std::string(33, '0') + ".";
  const Bytes write{0x05, 0x00, 0x01, 0x05, 0x78, 0x56, 0x34, 0x12};
  constexpr std::uint8_t kOk = 1;
  constexpr std::uint8_t kFault = 4;
  for (const auto& [next, result] : {std::pair{fine, kOk}, std::pair{fault, kFault}}) {
    simulator::ScriptedTarget target{taken + next};
    Bench bench{&target};
    bench.send(kConnectSwd);
    CHECK(bench.send(write) == Bytes{0x05, 0x01, result});
    // Nothing more, and nothing less.
    CHECK(target.seen().size() == taken.size() + next.size());
  }
}

TEST_CASE("the target keeps SWDIO between two sequences that come from it") {
  // One bit to the target, 8 and 4 from it, the first of which is the turnaround, and one to it.
  simulator::ScriptedTarget target{
      "."
      ".0110010"
      "0110"
      "."};
  Bench bench{&target};
  bench.send(kConnectSwd);
  CHECK(bench.send({0x1D, 0x04, 0x01, 0x01, 0x88, 0x84, 0x01, 0x00}) ==
        Bytes{0x1D, 0x00, 0x4D, 0x06});
  CHECK(target.seen() == "1............0");
}

TEST_CASE("a target that is busy for good costs half a second, however patient the host is") {
  DebugPortTap arm;
  arm.wait_for(~0U);
  TapChain chain{arm};
  Bench bench{&chain};
  bench.send(kConnectJtag);
  bench.send(kResetTaps);
  bench.send({0x04, 0x00, 0xFF, 0xFF, 0xFF, 0xFF});
  const auto start = bench.probe.model.now();
  CHECK(bench.send({0x05, 0x00, 0x01, 0x02}) == Bytes{0x05, 0x00, 0x02});
  const auto milliseconds = (bench.probe.model.now() - start) / (chip::ClockTree::kHclkHz / 1'000);
  CHECK(milliseconds >= 500);
  CHECK(milliseconds < 520);
}

TEST_CASE("a device that the chain does not have is refused before anything moves") {
  TapChain chain{};
  Bench bench{&chain};
  bench.send(kConnectJtag);
  const auto clocks = bench.probe.model.target_clocks();
  CHECK(bench.send({0x05, 0x01, 0x01, 0x02}) == Bytes{0x05, 0x00, 0xFF});
  CHECK(bench.send({0x06, 0x01, 0x01, 0x00, 0x0F}) == Bytes{0x06, 0x00, 0x00, 0xFF});
  CHECK(bench.send({0x08, 0x01, 0, 0, 0, 0}) == Bytes{0x08, 0xFF});
  CHECK(bench.send({0x16, 0x01}) == Bytes{0x16, 0xFF});
  CHECK(bench.send({0x15, 0x00}) == Bytes{0x15, 0xFF});
  CHECK(bench.send({0x15, 0x09, 4, 4, 4, 4, 4, 4, 4, 4, 4}) == Bytes{0x15, 0xFF});
  CHECK(bench.probe.model.target_clocks() == clocks);
}

TEST_CASE("the chain that the host describes outlives the session") {
  PlainTap first{5, 0x1234'5677};
  DebugPortTap arm;
  TapChain chain{first, arm};
  Bench bench{&chain};
  CHECK(bench.send({0x15, 0x02, 0x05, 0x04}) == Bytes{0x15, 0x00});
  bench.send(kConnectJtag);
  CHECK(bench.send({0x16, 0x01}) == Bytes{0x16, 0x00, 0x77, 0x04, 0xA0, 0x4B});
  CHECK(bench.send({0x16, 0x00}) == Bytes{0x16, 0x00, 0x77, 0x56, 0x34, 0x12});
}

TEST_CASE("the clock and the idle cycles can change in the middle of a JTAG session") {
  DebugPortTap arm;
  TapChain chain{arm};
  Bench bench{&chain};
  bench.send(kConnectJtag);
  bench.send(kResetTaps);
  const Bytes read_control{0x05, 0x00, 0x01, 0x06};
  const auto run = [&] {
    const auto start = bench.probe.model.now();
    const auto idle = chain.idle_clocks();
    CHECK(bench.send(read_control)[2] == 0x01);
    return std::pair{bench.probe.model.now() - start, chain.idle_clocks() - idle};
  };
  const auto [time, idle] = run();
  bench.send({0x04, 0x05, 0x00, 0x00, 0x00, 0x00});
  // The read itself, and the one that collects its value.
  CHECK(run().second - idle == 2 * 5);
  bench.send({0x11, 0x10, 0x27, 0x00, 0x00});
  CHECK(run().first > 100 * time);
}

TEST_CASE("a JTAG sequence whose bits don't fit in the answer is refused whole") {
  Bench bench;
  bench.send(kConnectJtag);
  const auto clocks = bench.probe.model.target_clocks();
  // Seventeen serial numbers fill the answer but for 50 bytes; then come 64 bytes of TDO.
  Bytes packet{0x7F, 18};
  for (int command = 0; command < 17; ++command) {
    packet.insert(packet.end(), {0x00, 0x03});
  }
  packet.insert(packet.end(), {0x14, 8});
  for (int entry = 0; entry < 8; ++entry) {
    packet.push_back(0x80);
    packet.insert(packet.end(), 8, 0xAA);
  }
  const Bytes answer = bench.send(packet);
  CHECK(answer[1] == 18);
  CHECK(Bytes{answer.end() - 2, answer.end()} == Bytes{0x14, 0xFF});
  CHECK(bench.probe.model.target_clocks() == clocks);
}

TEST_CASE("a JTAG sequence says so when the SPI fails") {
  Bench bench;
  bench.send(kConnectJtag);
  bench.probe.model.break_spi(simulator::SpiModel::Cure::Reset);
  const Bytes sequence{0x14, 0x02, 0x90, 0x12, 0x34, 0x88, 0x56};
  // The command after it still runs.
  CHECK(bench.send(Packet::joined({{0x7F, 0x02}, sequence, {0x03}})) ==
        Bytes{0x7F, 0x02, 0x14, 0xFF, 0x03, 0x00});
  bench.send(kConnectJtag);
  CHECK(bench.send(sequence) == Bytes{0x14, 0x00, 0xFF, 0xFF, 0xFF});
}

TEST_CASE("raw JTAG sequences run the TAPs") {
  PlainTap tap{5, 0x1234'5677};
  TapChain chain{tap};
  Bench bench{&chain};
  bench.send(kConnectJtag);
  // Test-Logic-Reset, Run-Test/Idle, Select-DR, two clocks to Shift-DR, then the IDCODE: 31 bits
  // and the last one with TMS high.
  CHECK(bench.send({0x14, 0x06, 0x45, 0xFF, 0x01, 0xFF, 0x41, 0xFF, 0x02, 0xFF, 0x9F, 0, 0, 0, 0,
                    0xC1, 0}) == Bytes{0x14, 0x00, 0x77, 0x56, 0x34, 0x12, 0x00});
}

TEST_CASE("a JTAG sequence is refused whole if it is cut short, does not fit or has no session") {
  Bench bench;
  const Bytes one_clock{0x14, 0x01, 0x01, 0x00};
  CHECK(bench.send(one_clock) == Bytes{0x14, 0xFF});
  bench.send(kConnectSwd);
  CHECK(bench.send(one_clock) == Bytes{0x14, 0xFF});
  bench.send(kConnectJtag);
  const auto clocks = bench.probe.model.target_clocks();
  CHECK(bench.send({0x14, 0x02, 0x01, 0x00, 0x08}) == kUnderstoodNothing);
  // An SWD sequence has no business in a JTAG session.
  CHECK(bench.send({0x1D, 0x01, 0x08, 0xFF}) == Bytes{0x1D, 0xFF});
  CHECK(bench.probe.model.target_clocks() == clocks);
}

TEST_CASE("the longest wait a host can ask for does not trip the watchdog") {
  Bench bench;
  const auto start = bench.probe.model.now();
  // Without a supply, the target's reset line stays low when the probe lets go of it.
  bench.send({0x10, 0x80, 0x80, 0xFF, 0xFF, 0xFF, 0xFF});
  const auto seconds = (bench.probe.model.now() - start) / chip::ClockTree::kHclkHz;
  CHECK(seconds == 3);
}

TEST_CASE("the reason for the last start can be asked for") {
  Bench bench;
  CHECK(bench.send({0x84}) == Bytes{0x84, 0x00, 0x02, 0x02, 0x34, 0x12, 0, 0, 5, 0, 0, 0});
}

TEST_CASE("asking for the bootloader ends the session and answers first") {
  Bench bench;
  bench.send(kConnectSwd);
  CHECK(bench.send({0x82}) == Bytes{0x82, 0x00});
  CHECK(bench.last.enter_bootloader);
  CHECK_FALSE(bench.probe.model.drives_target());
  bench.send({0x03});
  CHECK_FALSE(bench.last.enter_bootloader);
}

TEST_CASE("the slowest clock with the longest sequences keeps the watchdog fed") {
  Bench bench;
  std::uint8_t command = 0;
  SUBCASE("in SWD") {
    bench.send(kConnectSwd);
    command = 0x1D;
  }
  SUBCASE("in JTAG") {
    bench.send(kConnectJtag);
    command = 0x14;
  }
  bench.send({0x11, 0xE8, 0x03, 0x00, 0x00});
  bench.send({0x04, 0xFF, 0x00, 0x00, 0x00, 0x00});
  Bytes sequences{command, 55};
  for (int entry = 0; entry < 55; ++entry) {
    sequences.push_back(0x00);
    sequences.insert(sequences.end(), 8, 0xAA);
  }
  CHECK(bench.send(sequences) == Bytes{command, 0x00});
}

namespace {

/// Random packets that start with a command the probe has. The sanitizers, the library's own
/// checks and the simulated hardware are the judges.
class RandomPackets {
 public:
  explicit RandomPackets(std::uint32_t seed, std::size_t packet_size)
      : packet_size_{packet_size}, random_{seed} {}

  void send(int packets) {
    PlainTap other{5, 0x1234'5677};
    DebugPortTap arm;
    TapChain chain{arm, other};
    Bench bench{&chain};
    bench.packet_size = packet_size_;
    for (int packet = 0; packet < packets; ++packet) {
      CAPTURE(packet);
      if (below(4) == 0) {
        bench.send(below(2) == 0 ? kConnectSwd : kConnectJtag);
      }
      const Bytes answer = bench.send(next());
      REQUIRE(answer.size() <= packet_size_);
    }
  }

 private:
  static constexpr std::array<std::uint8_t, 33> kCommands{
      0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A,
      0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A,
      0x1B, 0x1C, 0x1D, 0x1E, 0x7E, 0x7F, 0x80, 0x81, 0x82, 0x83, 0x84,
  };

  [[nodiscard]] std::size_t below(std::size_t limit) { return random_() % limit; }

  [[nodiscard]] Bytes next() {
    Bytes packet;
    const std::size_t size = below(8) == 0 ? below(packet_size_ + 1) : below(24);
    for (std::size_t index = 0; index < size; ++index) {
      const bool command = index == 0 || below(4) == 0;
      packet.push_back(command ? kCommands.at(below(kCommands.size()))
                               : static_cast<std::uint8_t>(random_()));
    }
    return packet;
  }

  std::size_t packet_size_;
  std::mt19937 random_;
};

}  // namespace

// Several test cases, so that they can run at the same time: two with the packets of high-speed
// USB and two with those of full-speed USB.
TEST_CASE("random packets break nothing: 1") { RandomPackets{1, 512}.send(5'000); }

TEST_CASE("random packets break nothing: 2") { RandomPackets{2, 512}.send(5'000); }

TEST_CASE("random packets break nothing: 3") { RandomPackets{3, 64}.send(5'000); }

TEST_CASE("random packets break nothing: 4") { RandomPackets{4, 64}.send(5'000); }
