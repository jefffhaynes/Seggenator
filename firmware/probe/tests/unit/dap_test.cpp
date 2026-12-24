#include "debug/dap.hpp"

#include <algorithm>
#include <array>
#include <cstdint>
#include <initializer_list>
#include <random>
#include <span>
#include <string_view>
#include <vector>

#include "simulator/running_probe.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using debug::Dap;
using simulator::RunningProbe;

namespace {

using Bytes = std::vector<std::uint8_t>;

/// A probe with no target on its cable, and its CMSIS-DAP side.
class Bench {
 public:
  Bytes send(const Bytes& request) {
    std::array<std::uint8_t, Dap::kPacketSize> response{};
    last = dap.handle(request, std::span{response}.first(packet_size));
    const auto answer = std::span{response}.first(last.length);
    return {answer.begin(), answer.end()};
  }

  std::size_t packet_size = Dap::kPacketSize;
  RunningProbe probe;
  debug::Session session;
  Dap dap{session,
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
const Bytes kUnderstoodNothing{0xFF};

}  // namespace

TEST_CASE("the probe introduces itself") {
  Bench bench;
  CHECK(bench.send({0x00, 0x01}) == Packet::text_answer("dseg"));
  CHECK(bench.send({0x00, 0x02}) == Packet::text_answer("probe-hs CMSIS-DAP"));
  CHECK(bench.send({0x00, 0x03}) == Packet::text_answer("0123456789ABCDEF01234567"));
  CHECK(bench.send({0x00, 0x04}) == Packet::text_answer("2.1.1"));
  CHECK(bench.send({0x00, 0xF0}) == Bytes{0x00, 0x01, 0x11});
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
  CHECK(bench.send({0x02, 0x02}) == Bytes{0x02, 0x00});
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
  bench.send(kConnectSwd);
  constexpr std::uint8_t kReset = 0x80;
  const Bytes pull{0x10, 0x00, kReset, 0, 0, 0, 0};
  const Bytes release{0x10, kReset, kReset, 0, 0, 0, 0};
  CHECK((bench.send(pull)[1] & kReset) == 0);
  CHECK((bench.send(release)[1] & kReset) != 0);
  // Clock low, data low.
  CHECK((bench.send({0x10, 0x00, 0x03, 0, 0, 0, 0})[1] & 0x03) == 0x00);
  CHECK((bench.send({0x10, 0x01, 0x03, 0, 0, 0, 0})[1] & 0x03) == 0x01);
}

TEST_CASE("the longest wait a host can ask for does not trip the watchdog") {
  Bench bench;
  const auto start = bench.probe.model.now();
  bench.send({0x10, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF});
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
  bench.send(kConnectSwd);
  bench.send({0x11, 0xE8, 0x03, 0x00, 0x00});
  bench.send({0x04, 0xFF, 0x00, 0x00, 0x00, 0x00});
  Bytes sequences{0x1D, 55};
  for (int entry = 0; entry < 55; ++entry) {
    sequences.push_back(0x00);
    sequences.insert(sequences.end(), 8, 0xAA);
  }
  CHECK(bench.send(sequences) == Bytes{0x1D, 0x00});
}

namespace {

/// Random packets that start with a command the probe has. The sanitizers, the library's own
/// checks and the simulated hardware are the judges.
class RandomPackets {
 public:
  explicit RandomPackets(std::uint32_t seed, std::size_t packet_size)
      : packet_size_{packet_size}, random_{seed} {}

  void send(int packets) {
    Bench bench;
    bench.packet_size = packet_size_;
    for (int packet = 0; packet < packets; ++packet) {
      CAPTURE(packet);
      if (below(4) == 0) {
        bench.send(kConnectSwd);
      }
      const Bytes answer = bench.send(next());
      REQUIRE(answer.size() <= packet_size_);
    }
  }

 private:
  static constexpr std::array<std::uint8_t, 21> kCommands{
      0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A,
      0x10, 0x11, 0x12, 0x13, 0x1D, 0x7E, 0x7F, 0x82, 0x83, 0x84,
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
