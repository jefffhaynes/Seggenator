#include "board/serial_port.hpp"

#include <algorithm>
#include <chrono>
#include <cstdint>
#include <optional>
#include <vector>

#include "board/board.hpp"
#include "chip/watchdog.hpp"
#include "simulator/running_probe.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using namespace std::chrono_literals;
using board::SerialPort;
using simulator::RunningProbe;

namespace {

using Bytes = std::vector<std::uint8_t>;

/// A probe whose target has a serial port.
class Bench {
 public:
  /// Waits until the probe has sent everything, and not a cycle longer.
  static void finish_sending() {
    while (SerialPort::sending()) {
    }
  }

  void receive(const Bytes& bytes, std::uint32_t hz) {
    probe.model.send_serial(bytes, hz);
    while (probe.model.serial_is_arriving()) {
      // About as long as a byte takes.
      chip::Watchdog::wait(std::chrono::microseconds{(10'000'000 / hz) + 1});
    }
  }

  Bytes read(std::size_t most) {
    Bytes bytes(most);
    bytes.resize(port.read(bytes).size());
    return bytes;
  }

  static Bytes counting(std::size_t count) {
    Bytes bytes(count);
    std::uint8_t value = 0;
    for (std::uint8_t& byte : bytes) {
      byte = value++;
    }
    return bytes;
  }

  RunningProbe probe;
  SerialPort port;
};

}  // namespace

TEST_CASE("the serial port receives without a debug session") {
  Bench bench;
  bench.receive({'h', 'i'}, 115'200);
  CHECK(bench.port.unread() == 2);
  CHECK(bench.read(1) == Bytes{'h'});
  CHECK(bench.read(10) == Bytes{'i'});
  CHECK(bench.read(10).empty());
  CHECK_FALSE(bench.probe.model.drives_target());
}

TEST_CASE("the serial port works both ways at any rate it can make") {
  for (const std::uint32_t hz : {600U, 9'600U, 115'200U, 921'600U, 2'000'000U, 2'250'000U}) {
    CAPTURE(hz);
    REQUIRE(SerialPort::can_run_at(hz));
    Bench bench;
    const board::TargetDrive drive;
    SerialPort::set_format({.hz = hz, .frame = {}});
    const Bytes data = Bench::counting(300);
    bench.port.send(data);
    bench.receive(data, hz);
    Bench::finish_sending();
    CHECK(bench.probe.model.take_serial(hz) == data);
    CHECK(bench.read(400) == data);
  }
}

TEST_CASE("the serial port sends and checks parity, and leaves time for two stop bits") {
  using chip::Uart;
  using Format = simulator::UartModel::Format;
  constexpr std::uint32_t kHz = 115'200;
  struct Case {
    Uart::Frame frame;
    Format line;
  };
  for (const Case& each : {
           Case{.frame = {.parity = Uart::Parity::Even},
                .line = {.hz = kHz, .parity = Format::Parity::Even}},
           Case{.frame = {.parity = Uart::Parity::Odd},
                .line = {.hz = kHz, .parity = Format::Parity::Odd}},
           Case{.frame = {.stop_bits = Uart::StopBits::Two}, .line = {.hz = kHz, .stop_bits = 2}},
           Case{.frame = {.parity = Uart::Parity::Even, .stop_bits = Uart::StopBits::Two},
                .line = {.hz = kHz, .parity = Format::Parity::Even, .stop_bits = 2}},
           Case{.frame = {}, .line = {.hz = kHz}},
       }) {
    CAPTURE(static_cast<int>(each.line.parity));
    CAPTURE(each.line.stop_bits);
    Bench bench;
    const board::TargetDrive drive;
    SerialPort::set_format({.hz = kHz, .frame = each.frame});
    const Bytes data = Bench::counting(256);
    bench.port.send(data);
    bench.probe.model.send_serial(data, each.line);
    Bench::finish_sending();
    while (bench.probe.model.serial_is_arriving()) {
      chip::Watchdog::wait(100us);
    }
    CHECK(bench.probe.model.take_serial(each.line) == data);
    CHECK(bench.read(300) == data);
  }
}

TEST_CASE("the serial port knows when the last byte has left") {
  Bench bench;
  std::optional<board::TargetDrive> drive{std::in_place};
  for (int round = 0; round < 3; ++round) {
    CHECK_FALSE(SerialPort::sending());
    bench.port.send(Bytes{1, 2, 3});
    CHECK(SerialPort::sending());
    Bench::finish_sending();
  }
  // Had one still been on its way, it would be garbled by the next line, or lost in the one after.
  SerialPort::set_format({.hz = 9'600, .frame = {}});
  drive.reset();
  chip::Watchdog::wait(10ms);
  CHECK(bench.probe.model.take_serial(115'200) == Bytes{1, 2, 3, 1, 2, 3, 1, 2, 3});
}

TEST_CASE("the serial port sends again after the lines have changed hands") {
  Bench bench;
  for (std::uint8_t session = 0; session < 3; ++session) {
    const board::TargetDrive drive;
    bench.port.send(Bytes{session});
    Bench::finish_sending();
  }
  CHECK(bench.probe.model.take_serial(115'200) == Bytes{0, 1, 2});
}

TEST_CASE("the serial port keeps a copy of what it sends") {
  Bench bench;
  const board::TargetDrive drive;
  Bytes data{1, 2, 3, 4};
  bench.port.send(data);
  std::ranges::fill(data, std::uint8_t{0});
  Bench::finish_sending();
  CHECK(bench.probe.model.take_serial(115'200) == Bytes{1, 2, 3, 4});
}

TEST_CASE("the serial port drops what nobody reads, and recovers") {
  Bench bench;
  SerialPort::set_format({.hz = 1'000'000, .frame = {}});
  bench.receive(Bench::counting(5'000), 1'000'000);
  CHECK(bench.port.unread() == 0);
  bench.receive({1, 2, 3}, 1'000'000);
  CHECK(bench.read(10) == Bytes{1, 2, 3});
}
