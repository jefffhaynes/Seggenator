#include "debug/trace.hpp"

#include <array>
#include <chrono>
#include <cstdint>
#include <span>
#include <vector>

#include "chip/interrupt_lock.hpp"
#include "chip/time.hpp"
#include "debug/trace_commands.hpp"
#include "simulator/running_probe.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using namespace std::chrono_literals;
using debug::DapOutcome;
using debug::Trace;
using simulator::RunningProbe;

namespace {

using Bytes = std::vector<std::uint8_t>;

/// A probe whose target sends trace data, and the commands that a host uses to get at it.
class Bench {
 public:
  /// Runs one command and returns its answer without the command's own byte. Nothing if the
  /// command was cut short.
  Bytes send(const Bytes& request, std::size_t room = 512) {
    std::array<std::uint8_t, 512> response{};
    core::ByteReader reader{request};
    core::ByteWriter writer{std::span{response}.first(room)};
    const auto outcome = commands.run(reader.u8(), reader, writer);
    if (outcome == DapOutcome::Truncated) {
      CHECK(writer.size() == 0);
      return {};
    }
    CHECK(reader.remaining() == 0);
    if (outcome != DapOutcome::Answered) {
      CHECK(writer.size() == 0);
      return {outcome == DapOutcome::Ok ? std::uint8_t{0x00} : std::uint8_t{0xFF}};
    }
    const auto answer = std::span{response}.first(writer.size());
    return {answer.begin(), answer.end()};
  }

  /// Lets the target send `bytes` and waits until they have arrived.
  void receive(std::span<const std::uint8_t> bytes, std::uint32_t hz) {
    probe.model.send_trace(bytes, hz);
    while (probe.model.trace_is_arriving()) {
      // About as long as a byte takes.
      chip::CycleClock::wait(std::chrono::microseconds{(10'000'000 / hz) + 1});
    }
  }

  /// Reads everything that has been captured, `piece` bytes at a time.
  Bytes read_all(std::size_t piece) {
    Bytes all;
    while (trace.unread() > 0) {
      Bytes part(piece);
      const auto read = trace.read(part);
      all.insert(all.end(), read.begin(), read.end());
    }
    return all;
  }

  /// `count` bytes in which a missing or a repeated one shows.
  static Bytes pattern(std::size_t count) {
    Bytes bytes(count);
    std::uint32_t value = 1;
    for (std::uint8_t& byte : bytes) {
      value = (value * 1'103'515'245) + 12'345;
      byte = static_cast<std::uint8_t>(value >> 16);
    }
    return bytes;
  }

  RunningProbe probe;
  Trace trace;
  debug::TraceCommands commands{trace};
};

const Bytes kStart{0x1A, 0x01};
const Bytes kStop{0x1A, 0x00};
const Bytes kStatus{0x1B};

}  // namespace

TEST_CASE("trace is captured at any rate the port can make") {
  for (const std::uint32_t hz : {1'100U, 115'200U, 2'000'000U, 3'999'999U, 4'500'000U}) {
    CAPTURE(hz);
    Bench bench;
    REQUIRE(bench.trace.set_rate(hz).has_value());
    bench.trace.start();
    const Bytes sent = Bench::pattern(300);
    bench.receive(sent, hz);
    CHECK(bench.trace.unread() == sent.size());
    CHECK(bench.read_all(100) == sent);
    CHECK_FALSE(bench.trace.take_overrun());
  }
}

TEST_CASE("the host is told the rate it really gets") {
  Bench bench;
  CHECK(bench.send({0x19, 0x80, 0x84, 0x1E, 0x00}) == Bytes{0x80, 0x84, 0x1E, 0x00});
  // 7 MHz and 0 are out of reach. The rate stays 2 MHz.
  CHECK(bench.send({0x19, 0xC0, 0xCF, 0x6A, 0x00}) == Bytes{0, 0, 0, 0});
  CHECK(bench.send({0x19, 0, 0, 0, 0}) == Bytes{0, 0, 0, 0});
  bench.send(kStart);
  const Bytes sent = Bench::pattern(10);
  bench.receive(sent, 2'000'000);
  CHECK(bench.read_all(10) == sent);
  // 4 MHz comes out as 72 MHz divided by 18.
  CHECK(bench.trace.set_rate(4'100'000) == 4'000'000);
}

TEST_CASE("the rate can change while a capture runs") {
  Bench bench;
  bench.trace.start();
  REQUIRE(bench.trace.set_rate(500'000).has_value());
  const Bytes sent = Bench::pattern(10);
  bench.receive(sent, 500'000);
  CHECK(bench.read_all(10) == sent);
}

TEST_CASE("the ring holds as much as it says, wherever it starts") {
  Bench bench;
  REQUIRE(bench.trace.set_rate(4'500'000).has_value());
  bench.trace.start();
  for (int round = 0; round < 3; ++round) {
    const Bytes few = Bench::pattern(1'000);
    bench.receive(few, 4'500'000);
    CHECK(bench.read_all(300) == few);
    const Bytes full = Bench::pattern(Trace::kBufferSize);
    bench.receive(full, 4'500'000);
    CHECK(bench.trace.unread() == Trace::kBufferSize);
    CHECK(bench.read_all(512) == full);
    CHECK_FALSE(bench.trace.take_overrun());
  }
}

TEST_CASE("a capture that starts while the last one fills its ring begins with nothing lost") {
  Bench bench;
  bench.trace.start();
  {
    // The interrupt that counts a full ring comes too late to belong to the first capture.
    const chip::InterruptLock lock;
    bench.receive(Bench::pattern(Trace::kBufferSize), 1'000'000);
    bench.trace.start();
  }
  CHECK(bench.trace.unread() == 0);
  CHECK_FALSE(bench.trace.take_overrun());
  const Bytes next = Bench::pattern(20);
  bench.receive(next, 1'000'000);
  CHECK(bench.read_all(20) == next);
}

TEST_CASE("lost trace data is reported once, and what follows is whole") {
  // Just past the ring's size, and so far past it that its write position is back where it was.
  for (const std::size_t count :
       {std::size_t{Trace::kBufferSize} + 1, std::size_t{Trace::kBufferSize} * 2,
        (std::size_t{Trace::kBufferSize} * 3) + 7}) {
    CAPTURE(count);
    Bench bench;
    bench.send(kStart);
    bench.receive(Bench::pattern(count), 1'000'000);
    CHECK(bench.send(kStatus) == Bytes{0x81, 0, 0, 0, 0});
    CHECK(bench.send(kStatus) == Bytes{0x01, 0, 0, 0, 0});
    const Bytes next = Bench::pattern(20);
    bench.receive(next, 1'000'000);
    CHECK(bench.read_all(20) == next);
  }
}

TEST_CASE("captured data outlives the capture, until the next one starts") {
  Bench bench;
  CHECK(bench.send(kStatus) == Bytes{0x00, 0, 0, 0, 0});
  CHECK(bench.send(kStart) == Bytes{0x00});
  CHECK(bench.send(kStatus) == Bytes{0x01, 0, 0, 0, 0});
  bench.receive(Bytes{1, 2, 3, 4, 5}, 1'000'000);
  CHECK(bench.send(kStop) == Bytes{0x00});
  bench.receive(Bytes{6}, 1'000'000);
  CHECK(bench.send(kStatus) == Bytes{0x00, 5, 0, 0, 0});
  // Two bytes at most, as asked for; then all that is left.
  CHECK(bench.send({0x1C, 2, 0}) == Bytes{0x00, 2, 0, 1, 2});
  CHECK(bench.send({0x1C, 0xFF, 0xFF}) == Bytes{0x00, 3, 0, 3, 4, 5});

  bench.send(kStart);
  bench.receive(Bytes{7}, 1'000'000);
  bench.send(kStart);
  CHECK(bench.trace.unread() == 0);
}

TEST_CASE("an answer takes as much trace data as it has room for") {
  Bench bench;
  bench.send(kStart);
  const Bytes sent = Bench::pattern(100);
  bench.receive(sent, 1'000'000);
  const Bytes answer = bench.send({0x1C, 0xFF, 0xFF}, 30);
  CHECK(answer.size() == 30);
  CHECK(answer[1] == 27);
  CHECK(bench.trace.unread() == 73);
}

TEST_CASE("the extended status has the parts that the host asks for") {
  Bench bench;
  bench.send(kStart);
  bench.receive(Bytes{1, 2, 3}, 1'000'000);
  CHECK(bench.send({0x1E, 0b00}) == Bytes{});
  CHECK(bench.send({0x1E, 0b01}) == Bytes{0x01});
  CHECK(bench.send({0x1E, 0b10}) == Bytes{3, 0, 0, 0});
  CHECK(bench.send({0x1E, 0b11}) == Bytes{0x01, 3, 0, 0, 0});
}

TEST_CASE("a mode or a transport that the probe does not have is refused") {
  Bench bench;
  CHECK(bench.send({0x18, 1}) == Bytes{0x00});
  bench.send(kStart);
  // Manchester encoding. The host must not take what the UART makes of it for data.
  CHECK(bench.send({0x18, 2}) == Bytes{0xFF});
  CHECK_FALSE(bench.trace.running());
  CHECK(bench.send({0x18, 0}) == Bytes{0x00});

  CHECK(bench.send({0x17, 2}) == Bytes{0x00});
  CHECK(bench.trace.transport() == Trace::Transport::Endpoint);
  CHECK(bench.send({0x17, 3}) == Bytes{0xFF});
  CHECK(bench.trace.transport() == Trace::Transport::Endpoint);
}

TEST_CASE("a trace command that is cut short does nothing") {
  Bench bench;
  bench.trace.start();
  for (const Bytes& request :
       {Bytes{0x17}, Bytes{0x18}, Bytes{0x19, 1, 2, 3}, Bytes{0x1A}, Bytes{0x1C, 1}, Bytes{0x1E}}) {
    CHECK(bench.send(request).empty());
  }
  CHECK(bench.trace.running());
}
