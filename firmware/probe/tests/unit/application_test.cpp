#include <algorithm>
#include <array>
#include <chrono>
#include <cstdint>
#include <optional>
#include <vector>

#include "board/serial_port.hpp"
#include "chip/backup_memory.hpp"
#include "chip/failed_starts.hpp"
#include "chip/watchdog.hpp"
#include "simulator/failure.hpp"
#include "unit/application_bench.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using namespace std::chrono_literals;
using usb::Endpoint;

namespace {

using Bench = ApplicationBench;
using Bytes = Bench::Bytes;

const Bytes kConnectSwd{0x02, 0x01};
const Bytes kConnectJtag{0x02, 0x02};
/// Over the trace endpoint, at 4.5 MHz, from now on.
const Bytes kStreamTrace{0x7F, 0x03, 0x17, 0x02, 0x19, 0x20, 0xAA, 0x44, 0x00, 0x1A, 0x01};
const Bytes kStopTrace{0x1A, 0x00};
constexpr std::uint32_t kTraceHz = 4'500'000;

/// A request frame of dseg's own protocol.
class Frame {
 public:
  static std::uint8_t low(std::size_t value) { return static_cast<std::uint8_t>(value); }

  static Bytes info() { return {1, 1, 0, 0, 0x34, 0x12, 0, 0}; }
  static Bytes connect_swd() { return {1, 3, 0, 0, 0x34, 0x12, 1, 0, 1}; }
  static Bytes disconnect() { return {1, 4, 0, 0, 0x34, 0x12, 0, 0}; }
  static Bytes set_clock(std::uint32_t hz) {
    return {1, 2, 0, 0, 0x34, 0x12, 4, 0, low(hz), low(hz >> 8), low(hz >> 16), low(hz >> 24)};
  }

  /// A sequence of as many bits as make the frame `length` bytes long.
  static Bytes sequence(std::size_t length) {
    constexpr std::size_t kHeader = 10;
    const std::size_t bits = 8 * (length - kHeader);
    Bytes frame{1, 5, 0, 0, 0x34, 0x12, low(length - 8), high(length - 8), low(bits), high(bits)};
    frame.resize(length, 0xFF);
    return frame;
  }

 private:
  static std::uint8_t high(std::size_t value) { return low(value >> 8); }
};

const Bytes kSequenceDone{1, 5, 0, 0, 0x34, 0x12, 0, 0};
const Bytes kSequenceMalformed{1, 5, 2, 0, 0x34, 0x12, 0, 0};

}  // namespace

TEST_CASE("a request that fills its packet is answered at either speed") {
  for (const usb::Speed speed : {usb::Speed::High, usb::Speed::Full}) {
    const std::size_t packet_size = usb::Descriptors::bulk_packet_size(speed);
    CAPTURE(packet_size);
    Bench bench{speed};
    CHECK(bench.dap({0x00, 0xFF}) == Bytes{0x00, 0x02, static_cast<std::uint8_t>(packet_size),
                                           static_cast<std::uint8_t>(packet_size >> 8)});
    // One LED command after another, and an unknown command at the end.
    Bytes request{0x7F, static_cast<std::uint8_t>((packet_size - 2) / 3)};
    while (request.size() + 3 <= packet_size) {
      request.insert(request.end(), {0x01, 0x00, 0x00});
    }
    request.resize(packet_size, 0x7D);
    CHECK(bench.dap(request).size() >= 2);
  }
}

TEST_CASE("trace streams to the host without a gap at the fastest rate") {
  for (const usb::Speed speed : {usb::Speed::High, usb::Speed::Full}) {
    Bench bench{speed};
    bench.dap(kStreamTrace);
    const Bytes sent = Bench::pattern(10'000);
    bench.probe.model.send_trace(sent, kTraceHz);
    Bytes received;
    bench.run_until([&] {
      const Bytes more = bench.take_stream(Endpoint::DapTrace);
      received.insert(received.end(), more.begin(), more.end());
      return received.size() >= sent.size();
    });
    CHECK(received == sent);
  }
}

TEST_CASE("a trickle of trace data reaches the host at once, and not in a flood of packets") {
  Bench bench;
  bench.dap(kStreamTrace);
  bench.probe.model.send_trace(Bytes{1}, kTraceHz);
  bench.run(1ms);
  CHECK(bench.take_stream(Endpoint::DapTrace) == Bytes{1});

  // 10 ms' worth, at 4,500 bytes in that time.
  bench.probe.model.send_trace(Bench::pattern(4'500), kTraceHz);
  bench.run(12ms);
  std::size_t transfers = 0;
  while (bench.host.receive(Endpoint::DapTrace)) {
    ++transfers;
  }
  CHECK(transfers >= 9);
  CHECK(transfers <= 21);
}

TEST_CASE("trace data that would fill a packet does not wait for more") {
  // One byte leaves at once, and the rest together a moment later.
  for (const std::size_t count : {64U, 65U, 66U, 128U, 129U, 130U}) {
    CAPTURE(count);
    Bench bench{usb::Speed::Full};
    bench.dap(kStreamTrace);
    const Bytes sent = Bench::pattern(count);
    bench.probe.model.send_trace(sent, kTraceHz);
    bench.run(3ms);
    CHECK(bench.take_stream(Endpoint::DapTrace) == sent);
  }
}

TEST_CASE("the end of the trace still comes after the host has stopped it") {
  Bench bench;
  bench.dap(kStreamTrace);
  bench.host.set_reading(Endpoint::DapTrace, false);
  const Bytes sent = Bench::pattern(2'000);
  bench.probe.model.send_trace(sent, kTraceHz);
  bench.run_until([&] { return !bench.probe.model.trace_is_arriving(); });
  bench.dap(kStopTrace);
  bench.host.set_reading(Endpoint::DapTrace, true);
  bench.run(5ms);
  CHECK(bench.take_stream(Endpoint::DapTrace) == sent);
}

TEST_CASE("trace that nobody reads holds nothing up, and shows as lost") {
  Bench bench;
  bench.dap(kStreamTrace);
  bench.host.set_reading(Endpoint::DapTrace, false);
  bench.probe.model.send_trace(Bench::pattern(12'000), kTraceHz);
  bench.run_until([&] { return !bench.probe.model.trace_is_arriving(); });
  CHECK(bench.dap({0x1B})[1] == 0x81);
}

TEST_CASE("trace for the command transport stays off the endpoint") {
  Bench bench;
  bench.dap({0x7F, 0x02, 0x17, 0x01, 0x1A, 0x01});
  bench.probe.model.send_trace(Bytes{1, 2, 3}, 1'000'000);
  bench.run(1ms);
  CHECK(bench.take_stream(Endpoint::DapTrace).empty());
  CHECK(bench.dap({0x1C, 0xFF, 0x00}) == Bytes{0x1C, 0x01, 3, 0, 1, 2, 3});
}

TEST_CASE("trace and serial data get through while a debugger keeps the probe busy") {
  constexpr std::uint32_t kTraceRate = 72'000'000 / 26;
  constexpr std::uint32_t kSerialRate = 1'800'000;
  Bench bench;
  bench.dap(kStreamTrace);
  bench.dap({0x19, Frame::low(kTraceRate), Frame::low(kTraceRate >> 8),
             Frame::low(kTraceRate >> 16), 0x00});
  bench.host.set_serial_rate(kSerialRate);
  // At 281.25 kHz, 2,924 clocks take 10.4 ms: as long as the longest transfer, of 508 reads, does
  // at the default clock. The probe holds several of these requests, so it starts the next one as
  // soon as it has seen to everything else once.
  bench.dap(kConnectSwd);
  bench.dap({0x11, 0xA2, 0x4A, 0x04, 0x00});
  constexpr int kLongestSequences = 11;
  constexpr std::uint8_t kRest = 108;
  Bytes request{0x7F, kLongestSequences + 1};
  for (int sequence = 0; sequence < kLongestSequences; ++sequence) {
    request.insert(request.end(), {0x12, 0});
    request.resize(request.size() + 32, 0xFF);
  }
  request.insert(request.end(), {0x12, kRest});
  request.resize(request.size() + 14, 0xFF);
  constexpr int kRequests = 16;
  for (int count = 0; count < kRequests; ++count) {
    bench.host.send(Endpoint::DapRequest, request);
  }

  const Bytes trace = Bench::pattern(kTraceRate / 100);
  const Bytes text = Bench::pattern(kSerialRate / 100);
  bench.probe.model.send_trace(trace, kTraceRate);
  bench.probe.model.send_serial(text, kSerialRate);
  bench.run_until([&] {
    return !bench.probe.model.trace_is_arriving() && !bench.probe.model.serial_is_arriving();
  });
  // It was busy all the time.
  REQUIRE(bench.host.unsent(Endpoint::DapRequest) > 0);
  bench.run(80ms);
  CHECK(bench.take_stream(Endpoint::DapTrace) == trace);
  CHECK(bench.take_stream(Endpoint::SerialToHost) == text);
  for (int count = 0; count < kRequests; ++count) {
    REQUIRE(bench.host.receive(Endpoint::DapAnswer).has_value());
  }
  CHECK(bench.dap({0x1B})[1] == 0x01);
}

TEST_CASE("the serial port carries long texts both ways at the same time") {
  constexpr std::uint32_t kHz = 2'000'000;
  for (const usb::Speed speed : {usb::Speed::High, usb::Speed::Full}) {
    Bench bench{speed};
    bench.dap(kConnectSwd);
    bench.host.set_serial_rate(kHz);
    bench.run(1ms);
    const Bytes text = Bench::pattern(5'000);
    bench.host.send(Endpoint::SerialFromHost, text);
    bench.probe.model.send_serial(text, kHz);
    Bytes at_host;
    Bytes at_target;
    bench.run_until([&] {
      const Bytes more = bench.take_stream(Endpoint::SerialToHost);
      at_host.insert(at_host.end(), more.begin(), more.end());
      const Bytes sent = bench.probe.model.take_serial(kHz);
      at_target.insert(at_target.end(), sent.begin(), sent.end());
      return at_host.size() >= text.size() && at_target.size() >= text.size();
    });
    CHECK(at_host == text);
    CHECK(at_target == text);
  }
}

TEST_CASE("a full packet for the serial port does not wait for another") {
  Bench bench{usb::Speed::Full};
  bench.dap(kConnectSwd);
  const Bytes packet = Bench::pattern(64);
  bench.host.send(Endpoint::SerialFromHost, packet);
  bench.run(10ms);
  CHECK(bench.probe.model.take_serial(115'200) == packet);
}

TEST_CASE("an empty packet for the serial port does not stop the next one") {
  Bench bench;
  bench.dap(kConnectSwd);
  bench.host.send(Endpoint::SerialFromHost, {});
  bench.run(1ms);
  bench.host.send(Endpoint::SerialFromHost, Bytes{'a'});
  bench.run(1ms);
  CHECK(bench.probe.model.take_serial(115'200) == Bytes{'a'});
}

TEST_CASE("the serial port's rate changes only between texts") {
  Bench bench;
  bench.dap(kConnectSwd);
  bench.host.send(Endpoint::SerialFromHost, Bytes{'a', 'b', 'c'});
  bench.application.step();
  bench.host.set_serial_rate(9'600);
  bench.run(1ms);
  CHECK(bench.probe.model.take_serial(115'200) == Bytes{'a', 'b', 'c'});
  bench.host.send(Endpoint::SerialFromHost, Bytes{'d'});
  bench.run(3ms);
  CHECK(bench.probe.model.take_serial(9'600) == Bytes{'d'});
}

TEST_CASE("a text goes out at the rate that was set when the host sent it") {
  Bench bench;
  bench.dap(kConnectSwd);
  // This takes 43 ms to leave, so the probe has all of what follows before it can do any of it.
  const Bytes first = Bench::pattern(500);
  bench.host.send(Endpoint::SerialFromHost, first);
  bench.run(1ms);
  bench.host.set_serial_rate(9'600);
  bench.run(1ms);
  bench.host.send(Endpoint::SerialFromHost, Bytes{'2'});
  bench.run(1ms);
  REQUIRE(bench.host.unsent(Endpoint::SerialFromHost) == 0);
  bench.host.set_serial_rate(1'000'000);
  bench.run(1ms);
  // The probe has no room for this one yet.
  bench.host.send(Endpoint::SerialFromHost, Bytes{'3'});
  bench.run(1ms);
  REQUIRE(bench.host.unsent(Endpoint::SerialFromHost) == 1);
  REQUIRE(bench.probe.model.serial_is_leaving());

  // The main loop waits meanwhile, so that the next text can't follow before this one is checked.
  const auto finish_sending = [&] {
    while (bench.probe.model.serial_is_leaving()) {
      chip::CycleClock::wait(10us);
    }
  };
  finish_sending();
  CHECK(bench.probe.model.take_serial(115'200) == first);
  bench.run_until([&] { return bench.probe.model.serial_is_leaving(); });
  finish_sending();
  CHECK(bench.probe.model.take_serial(9'600) == Bytes{'2'});
  bench.run(1ms);
  CHECK(bench.probe.model.take_serial(1'000'000) == Bytes{'3'});
}

TEST_CASE("a rate that was set for the next text outlives a reset of the bus") {
  Bench bench;
  bench.dap(kConnectSwd);
  bench.host.send(Endpoint::SerialFromHost, Bench::pattern(100));
  bench.host.send(Endpoint::SerialFromHost, Bytes{'b'});
  bench.run_until([&] { return bench.host.unsent(Endpoint::SerialFromHost) == 0; });
  bench.host.set_serial_rate(9'600);
  bench.run(1ms);
  REQUIRE(bench.probe.model.serial_is_leaving());
  bench.host.reset();
  bench.run_until([&] { return !bench.host.configured(); });
  bench.run_until([&] { return bench.host.configured(); });
  CHECK(bench.probe.model.take_serial(115'200).size() < 101);
  bench.dap(kConnectSwd);
  bench.host.send(Endpoint::SerialFromHost, Bytes{'c'});
  bench.run(3ms);
  CHECK(bench.probe.model.take_serial(9'600) == Bytes{'c'});
}

TEST_CASE("the serial port sends only during an SWD session, and never blocks") {
  constexpr std::uint32_t kHz = 1'000'000;
  Bench bench;
  bench.host.set_serial_rate(kHz);
  const auto type = [&] {
    bench.host.send(Endpoint::SerialFromHost, Bench::pattern(1'000));
    bench.run(12ms);
    CHECK(bench.host.unsent(Endpoint::SerialFromHost) == 0);
    return bench.probe.model.take_serial(kHz).size();
  };
  CHECK(type() == 0);
  bench.dap(kConnectJtag);
  CHECK(type() == 0);
  bench.dap(kConnectSwd);
  CHECK(type() == 1'000);
}

TEST_CASE("native frames may be longer than a packet") {
  Bench bench;
  bench.native(Frame::connect_swd());
  // Within a packet, exactly one, just over it, and as long as they get.
  for (const std::size_t length : {11U, 512U, 513U, 1'024U, 2'048U}) {
    CAPTURE(length);
    const auto clocks = bench.probe.model.target_clocks();
    CHECK(bench.native(Frame::sequence(length)) == kSequenceDone);
    CHECK(bench.probe.model.target_clocks() - clocks == 8 * (length - 10));
  }
  CHECK(bench.native(Frame::info())[0] == 1);
}

TEST_CASE("a host may send native requests before it reads the answers") {
  Bench bench;
  bench.native(Frame::connect_swd());
  bench.host.set_reading(Endpoint::NativeAnswer, false);
  bench.host.send(Endpoint::NativeRequest, Frame::info());
  bench.host.send(Endpoint::NativeRequest, Frame::sequence(20));
  bench.run(1ms);
  bench.host.set_reading(Endpoint::NativeAnswer, true);
  bench.run(1ms);
  const auto info = bench.host.receive(Endpoint::NativeAnswer);
  REQUIRE(info.has_value());
  CHECK(info->size() == 18);
  CHECK(bench.host.receive(Endpoint::NativeAnswer) == kSequenceDone);
}

TEST_CASE("a native frame that is too long is refused, and the next one is not") {
  Bench bench;
  bench.native(Frame::connect_swd());
  for (const std::size_t length : {2'049U, 2'560U, 5'000U}) {
    CAPTURE(length);
    CHECK(bench.native(Frame::sequence(length)) == kSequenceMalformed);
    CHECK(bench.native(Frame::sequence(20)) == kSequenceDone);
  }
}

TEST_CASE("a native frame that ends early is refused, and the next one is not") {
  Bench bench;
  bench.native(Frame::connect_swd());
  Bytes cut = Frame::sequence(1'000);
  cut.resize(700);
  CHECK(bench.native(cut) == kSequenceMalformed);
  CHECK(bench.native(Frame::sequence(20)) == kSequenceDone);

  // Too short to answer.
  bench.host.send(Endpoint::NativeRequest, Bytes{1, 2, 3});
  CHECK(bench.native(Frame::sequence(20)) == kSequenceDone);

  // An empty packet, which some hosts send after a full one.
  bench.host.send(Endpoint::NativeRequest, {});
  CHECK(bench.native(Frame::sequence(512)) == kSequenceDone);
  bench.host.send(Endpoint::NativeRequest, {});
  CHECK(bench.native(Frame::sequence(20)) == kSequenceDone);
}

TEST_CASE("the bus may be reset while trace and serial data stream") {
  constexpr std::uint32_t kHz = 2'000'000;
  for (const usb::Speed speed : {usb::Speed::High, usb::Speed::Full}) {
    Bench bench{speed};
    bench.host.set_serial_rate(kHz);
    bench.dap(kStreamTrace);
    bench.run(1ms);
    // Enough to keep both busy through the reset, which takes 10 ms, and a while longer.
    bench.probe.model.send_trace(Bench::pattern(6'000), kTraceHz);
    bench.probe.model.send_serial(Bench::pattern(6'000), kHz);
    bench.run(2ms);
    bench.host.reset();
    bench.run_until([&] { return !bench.host.configured(); });
    bench.run_until([&] { return bench.host.configured(); });
    bench.run_until([&] { return !bench.probe.model.serial_is_arriving(); });
    bench.run(2ms);
    bench.take_stream(Endpoint::SerialToHost);

    // The trace has stopped with its session, and the port has not.
    CHECK(bench.take_stream(Endpoint::DapTrace).empty());
    const Bytes text = Bench::pattern(1'000);
    bench.dap(kStreamTrace);
    bench.probe.model.send_trace(text, kTraceHz);
    bench.probe.model.send_serial(text, kHz);
    bench.run(10ms);
    CHECK(bench.take_stream(Endpoint::DapTrace) == text);
    CHECK(bench.take_stream(Endpoint::SerialToHost) == text);
  }
}

TEST_CASE("a target whose computer has gone is let go, but keeps its power") {
  Bench bench;
  REQUIRE(bench.dap({0x80, 0x01})[1] == 0x00);
  bench.dap(kConnectSwd);
  bench.dap(kStreamTrace);
  bench.dap({0x01, 0x00, 0x01});
  bench.dap({0x10, 0x00, 0x80, 0, 0, 0, 0});
  constexpr unsigned kPortB = 1;
  constexpr unsigned kPortC = 2;
  const auto power = [&] { return bench.probe.model.pin_level(kPortB, 12); };
  const auto drives_lines = [&] { return bench.probe.model.pin_level(kPortB, 10); };
  const auto led = [&] { return bench.probe.model.pin_level(kPortC, 12); };
  REQUIRE(power());
  REQUIRE(drives_lines());
  REQUIRE(led());
  REQUIRE(bench.probe.model.holds_target_reset());

  SUBCASE("unplugged") {
    bench.host.unplug();
    bench.run(1ms);
    CHECK_FALSE(drives_lines());
    CHECK_FALSE(bench.probe.model.holds_target_reset());
    CHECK_FALSE(led());
    CHECK(power());
    bench.host.plug_in();
    bench.run_until([&] { return bench.host.configured(); });
  }
  SUBCASE("asleep") {
    bench.host.suspend();
    bench.run(1ms);
    CHECK_FALSE(drives_lines());
    CHECK_FALSE(bench.probe.model.holds_target_reset());
    CHECK_FALSE(led());
    CHECK(power());
    bench.host.resume();
  }
  SUBCASE("restarted") {
    bench.host.reset();
    bench.run_until([&] { return !bench.host.configured(); });
    bench.run(1ms);
    CHECK_FALSE(drives_lines());
    CHECK_FALSE(bench.probe.model.holds_target_reset());
    CHECK_FALSE(led());
    CHECK(power());
    bench.run_until([&] { return bench.host.configured(); });
  }

  CHECK(bench.dap({0x1B}) == Bytes{0x1B, 0x00, 0, 0, 0, 0});
  CHECK(bench.dap(kConnectSwd) == Bytes{0x02, 0x01});
  bench.run(1ms);
  CHECK(drives_lines());
  bench.dap({0x03});
  CHECK(bench.dap({0x80, 0x00})[1] == 0x00);
  CHECK_FALSE(bench.probe.model.drives_target());
}

TEST_CASE("a program that connects ends the session of another one") {
  constexpr std::uint8_t kPins = 0x10;
  constexpr std::uint8_t kReset = 0x80;
  const Bytes sequence{0x12, 8, 0xFF};
  const Bytes sequence_done{0x12, 0x00};
  const Bytes sequence_failed{0x12, 0xFF};
  constexpr std::uint8_t kNotConnected = 4;
  Bench bench;
  // The clocks that a sequence of 16 bytes takes on the wire, to tell the sessions' clocks apart.
  const auto sequence_time = [&] {
    const auto start = bench.probe.model.now();
    CHECK(bench.native(Frame::sequence(200)) == kSequenceDone);
    return bench.probe.model.now() - start;
  };

  bench.dap(kConnectSwd);
  CHECK(bench.dap(sequence) == sequence_done);
  CHECK(bench.native(Frame::sequence(20))[2] == kNotConnected);

  bench.native(Frame::set_clock(4'000'000));
  bench.native(Frame::connect_swd());
  const auto before = sequence_time();
  CHECK(bench.dap(sequence) == sequence_failed);
  // What the first one still does is lost on the second: its clock, nRESET, and that it goes.
  bench.dap({0x11, 0x10, 0x27, 0x00, 0x00});
  bench.dap({kPins, 0x00, kReset, 0, 0, 0, 0});
  CHECK_FALSE(bench.probe.model.holds_target_reset());
  CHECK(bench.dap({0x0A})[1] == 0xFF);
  CHECK(bench.probe.model.last_target_reset() == 0);
  bench.dap({0x03});
  CHECK(sequence_time() < before + (before / 10));

  // The serial port goes with whoever has the cable.
  bench.host.send(Endpoint::SerialFromHost, Bytes{'a'});
  bench.run(1ms);
  CHECK(bench.probe.model.take_serial(115'200) == Bytes{'a'});

  // And back.
  bench.dap(kConnectSwd);
  CHECK(bench.dap(sequence) == sequence_done);
  CHECK(bench.native(Frame::sequence(20))[2] == kNotConnected);
  CHECK(bench.native({1, 7, 0, 0, 0x34, 0x12, 1, 0, 1})[2] == kNotConnected);
  CHECK_FALSE(bench.probe.model.holds_target_reset());
  bench.native(Frame::disconnect());
  CHECK(bench.dap(sequence) == sequence_done);

  // Once nobody has the cable, anybody may reset the target.
  bench.dap({0x03});
  CHECK_FALSE(bench.probe.model.drives_target());
  bench.native({1, 7, 0, 0, 0x34, 0x12, 1, 0, 1});
  CHECK(bench.probe.model.holds_target_reset());
  bench.dap({0x03});
  CHECK_FALSE(bench.probe.model.holds_target_reset());
}

TEST_CASE("a session through dseg's own protocol ends with USB, too") {
  Bench bench;
  bench.native(Frame::connect_swd());
  bench.native({1, 7, 0, 0, 0x34, 0x12, 1, 0, 1});
  REQUIRE(bench.probe.model.drives_target());
  bench.host.unplug();
  bench.run(1ms);
  CHECK_FALSE(bench.probe.model.drives_target());
}

TEST_CASE("a program that starts endpoints over gets nothing that was meant for the last one") {
  Bench bench;
  // The last one has asked for an identification and a voltage, and for trace, and has read none of
  // it. It has also sent half a frame, and the serial port has carried one packet each way.
  bench.dap(kStreamTrace);
  bench.host.set_reading(Endpoint::DapAnswer, false);
  bench.host.set_reading(Endpoint::DapTrace, false);
  bench.host.set_reading(Endpoint::NativeAnswer, false);
  bench.host.send(Endpoint::DapRequest, Bytes{0x00, 0x04});
  bench.host.send(Endpoint::DapRequest, Bytes{0x81});
  bench.probe.model.send_trace(Bytes{9}, kTraceHz);
  bench.host.send(Endpoint::NativeRequest, Frame::info());
  Bytes half = Frame::sequence(1'000);
  half.resize(512);
  bench.host.send(Endpoint::NativeRequest, half);
  bench.host.send(Endpoint::SerialFromHost, Bytes{'a'});
  bench.probe.model.send_serial(Bytes{'b'}, 115'200);
  bench.run(3ms);
  CHECK(bench.take_stream(Endpoint::SerialToHost) == Bytes{'b'});

  constexpr std::array kEndpoints{
      Endpoint::DapRequest,    Endpoint::DapAnswer,    Endpoint::DapTrace,
      Endpoint::NativeRequest, Endpoint::NativeAnswer, Endpoint::SerialFromHost,
      Endpoint::SerialToHost,
  };
  SUBCASE("by choosing the interfaces' setting") {
    using usb::Interface;
    for (const Interface interface : {Interface::CmsisDap, Interface::Native,
                                      Interface::SerialControl, Interface::SerialData}) {
      bench.host.select(interface);
    }
  }
  SUBCASE("by clearing halts that there are not") {
    std::ranges::for_each(kEndpoints, [&](Endpoint endpoint) { bench.host.clear_halt(endpoint); });
  }
  SUBCASE("by clearing halts") {
    std::ranges::for_each(kEndpoints, [&](Endpoint endpoint) { bench.host.halt(endpoint); });
    // Data for the host does not end the halt.
    bench.probe.model.send_serial(Bytes{'x'}, 115'200);
    bench.run(1ms);
    std::ranges::for_each(kEndpoints, [&](Endpoint endpoint) { bench.host.clear_halt(endpoint); });
  }

  bench.host.set_reading(Endpoint::DapAnswer, true);
  bench.host.set_reading(Endpoint::DapTrace, true);
  bench.host.set_reading(Endpoint::NativeAnswer, true);
  CHECK(bench.dap(kConnectSwd) == kConnectSwd);
  CHECK(bench.native(Frame::connect_swd())[1] == 3);
  CHECK(bench.native(Frame::sequence(20)) == kSequenceDone);
  CHECK(bench.take_stream(Endpoint::DapTrace).empty());
  bench.probe.model.send_trace(Bytes{1, 2, 3}, kTraceHz);
  bench.host.send(Endpoint::SerialFromHost, Bytes{'c'});
  bench.probe.model.send_serial(Bytes{'d'}, 115'200);
  bench.run(3ms);
  CHECK(bench.take_stream(Endpoint::DapTrace) == Bytes{1, 2, 3});
  CHECK(bench.probe.model.take_serial(115'200) == Bytes{'c'});
  CHECK(bench.take_stream(Endpoint::SerialToHost) == Bytes{'d'});
}

TEST_CASE("text for the target survives its endpoint's fresh start") {
  Bench bench;
  bench.dap(kConnectSwd);
  bench.host.send(Endpoint::SerialFromHost, Bytes{'1', '2', '3', '4'});
  bench.host.send(Endpoint::SerialFromHost, Bytes{'5'});
  bench.run_until([&] { return bench.host.unsent(Endpoint::SerialFromHost) == 0; });
  REQUIRE(bench.probe.model.serial_is_leaving());
  bench.host.clear_halt(Endpoint::SerialFromHost);
  bench.host.send(Endpoint::SerialFromHost, Bytes{'6'});
  bench.run(3ms);
  CHECK(bench.probe.model.take_serial(115'200) == Bytes{'1', '2', '3', '4', '5', '6'});
}

TEST_CASE("the main loop notices a short circuit on the target's supply") {
  Bench bench;
  REQUIRE(bench.dap({0x80, 0x01})[1] == 0x00);
  bench.probe.model.set_shorted(true);
  bench.run(11ms);
  CHECK_FALSE(bench.probe.model.pin_level(1, 12));
  // And refuses to try again while it lasts.
  CHECK(bench.dap({0x80, 0x01})[1] == 0xFF);
}

TEST_CASE("the host learns the target's voltages") {
  Bench bench;
  bench.probe.model.set_target_supply(1'800);
  bench.run(50ms);
  const Bytes answer = bench.dap({0x81});
  REQUIRE(answer.size() == 5);
  for (const std::size_t offset : {1U, 3U}) {
    const int millivolts = answer[offset] | (answer[offset + 1] << 8);
    CHECK(millivolts > 1'780);
    CHECK(millivolts < 1'820);
  }
}

TEST_CASE("an application that stays up for ten seconds has not failed to start") {
  Bench bench;
  const auto fail = [] {
    chip::BackupMemory memory;
    return chip::FailedStarts::add(memory);
  };
  REQUIRE(fail() == 1);
  // Long waits, because passes of the loop take the simulator much longer.
  for (int second = 1; second < 10; ++second) {
    chip::CycleClock::wait(1s);
    bench.application.step();
  }
  CHECK(fail() == 2);
  chip::CycleClock::wait(1s);
  bench.application.step();
  CHECK(fail() == 1);
  // It counts from the start only, so a failure after that stays counted.
  chip::CycleClock::wait(11s);
  bench.application.step();
  CHECK(fail() == 2);
}

TEST_CASE("the bootloader starts after the answer to the request for it") {
  Bench bench;
  bench.host.send(Endpoint::DapRequest, Bytes{0x82});
  CHECK_THROWS_AS(bench.run(100ms), simulator::ChipReset);
  CHECK(bench.host.receive(Endpoint::DapAnswer) == Bytes{0x82, 0x00});
}
