#include "board/serial_port.hpp"

#include <algorithm>

#include "board/pins.hpp"
#include "chip/dma.hpp"
#include "chip/uart.hpp"

namespace dseg::board {

using chip::kUart4Port;
using chip::kUart4SendDma;
using chip::Uart;

SerialPort::SerialPort() {
  constexpr Uart::Rate kUsualRate = kUart4Port.closest_rate(Format{}.hz);
  ring_.start(kUart4Port.data_address());
  kUart4Port.start(kUsualRate, Uart::Direction::Both);
}

SerialPort::~SerialPort() {
  kSerialOut.configure(chip::PinMode::PullUp);
  ring_.stop();
  kUart4SendDma.stop();
  kUart4Port.stop();
}

void SerialPort::set_format(const Format& format) {
  kUart4Port.set_rate(kUart4Port.closest_rate(format.hz));
  kUart4Port.set_frame(format.frame, Uart::Direction::Both);
}

bool SerialPort::sending() const { return kUart4SendDma.remaining() > 0 || !kUart4Port.idle(); }

void SerialPort::send(std::span<const std::uint8_t> data) {
  if (data.empty()) {
    return;
  }
  // The end of the last debug session took the pin away from UART4. The latch is high so that the
  // pin's pull holds the line's idle level whenever UART4 does not drive it.
  kSerialOut.set_high();
  kSerialOut.configure(chip::PinMode::Alternate);
  const auto copy = std::span{outgoing_}.first(data.size());
  std::ranges::copy(data, copy.begin());
  kUart4Port.expect_bytes();
  kUart4SendDma.send(copy, kUart4Port.data_address());
}

}  // namespace dseg::board
