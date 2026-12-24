#include "usb/serial_interface.hpp"

#include <utility>

#include "core/byte_io.hpp"
#include "usb/endpoints.hpp"

namespace dseg::usb {

using board::SerialPort;
using chip::Uart;

void SerialInterface::take_next() {
  forget_received();
  listen();
}

auto SerialInterface::take_format() -> std::optional<Format> {
  return std::exchange(next_format_, std::nullopt);
}

bool SerialInterface::accept_line_coding() {
  const auto format = decode(offered_line_coding_);
  if (!format) {
    return false;
  }
  line_coding_ = offered_line_coding_;
  (received_length_ > 0 ? following_format_ : next_format_) = format;
  return true;
}

auto SerialInterface::decode(const LineCoding& coding) -> std::optional<Format> {
  constexpr std::uint8_t kOneStopBit = 0;
  constexpr std::uint8_t kTwoStopBits = 2;
  constexpr std::uint8_t kNoParity = 0;
  constexpr std::uint8_t kOddParity = 1;
  constexpr std::uint8_t kEvenParity = 2;
  constexpr std::uint8_t kDataBits = 8;

  core::ByteReader reader{coding};
  Format format{.hz = reader.u32(), .frame = {}};
  switch (reader.u8()) {
    case kOneStopBit:
      break;
    case kTwoStopBits:
      format.frame.stop_bits = Uart::StopBits::Two;
      break;
    default:
      return std::nullopt;
  }
  switch (reader.u8()) {
    case kNoParity:
      break;
    case kOddParity:
      format.frame.parity = Uart::Parity::Odd;
      break;
    case kEvenParity:
      format.frame.parity = Uart::Parity::Even;
      break;
    default:
      return std::nullopt;
  }
  if (reader.u8() != kDataBits || !SerialPort::can_run_at(format.hz)) {
    return std::nullopt;
  }
  return format;
}

bool SerialInterface::opened(std::uint16_t max_packet_size) {
  reset();
  max_packet_size_ = max_packet_size;
  sender_.opened(max_packet_size);
  listen();
  return listening_;
}

void SerialInterface::data_arrived(std::size_t length) {
  listening_ = false;
  received_length_ = length;
  if (length == 0) {
    listen();
  }
}

void SerialInterface::receiver_restarted() {
  listening_ = false;
  if (received_length_ == 0) {
    listen();
  }
}

void SerialInterface::reset() {
  listening_ = false;
  forget_received();
  sender_.reset();
}

void SerialInterface::forget_received() {
  received_length_ = 0;
  if (following_format_) {
    next_format_ = std::exchange(following_format_, std::nullopt);
  }
}

void SerialInterface::listen() {
  // One packet at a time: a full one is not always followed by another, and what it holds must not
  // wait for that.
  listening_ =
      Endpoints::transfer(Endpoint::SerialFromHost, std::span{received_}.first(max_packet_size_));
}

}  // namespace dseg::usb
