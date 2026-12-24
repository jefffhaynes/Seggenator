#include "usb/serial_interface.hpp"

#include <utility>

#include "core/byte_io.hpp"
#include "usb/stack.hpp"

namespace dseg::usb {

void SerialInterface::take_next() {
  received_length_ = 0;
  listen();
}

std::optional<std::uint32_t> SerialInterface::take_rate() {
  if (!std::exchange(line_coding_is_new_, false)) {
    return std::nullopt;
  }
  return core::ByteReader{line_coding_}.u32();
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

void SerialInterface::reset() {
  listening_ = false;
  received_length_ = 0;
  sender_.reset();
}

void SerialInterface::listen() {
  // One packet at a time: a full one is not always followed by another, and what it holds must not
  // wait for that.
  listening_ =
      Stack::transfer(Endpoint::SerialFromHost, std::span{received_}.first(max_packet_size_));
}

}  // namespace dseg::usb
