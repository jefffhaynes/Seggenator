#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>

#include "usb/stream_sender.hpp"

namespace dseg::usb {

/// The serial port as the host sees it: a modem of the CDC class, which every system has a driver
/// for.
class SerialInterface {
 public:
  /// Bytes from the host. They stay until `take_next`.
  [[nodiscard]] std::span<const std::uint8_t> received() const {
    return std::span{received_}.first(received_length_);
  }
  /// Drops them and lets the next ones in.
  void take_next();

  /// The bytes to the host.
  [[nodiscard]] StreamSender& sender() { return sender_; }

  /// The rate the host has chosen, in bits per second, if it has done so since the last call.
  [[nodiscard]] std::optional<std::uint32_t> take_rate();

  // What the USB stack reports.

  /// The host has configured the device: open the endpoints.
  bool opened(std::uint16_t max_packet_size);
  void data_arrived(std::size_t length);
  /// The bus was reset. Whatever was under way is gone.
  void reset();

  /// The rate and the format, as they go over USB: the host reads them from here and writes them
  /// here. Only the rate has an effect.
  [[nodiscard]] std::span<std::uint8_t> line_coding() { return line_coding_; }
  void line_coding_written() { line_coding_is_new_ = true; }

 private:
  void listen();

  /// 115,200 bit/s, as four bytes, then one stop bit, no parity and 8 data bits.
  alignas(4) std::array<std::uint8_t, 7> line_coding_{0x00, 0xC2, 0x01, 0x00, 0, 0, 8};
  bool line_coding_is_new_ = false;

  bool listening_ = false;
  std::uint16_t max_packet_size_ = 0;
  std::size_t received_length_ = 0;
  /// The USB controller writes here by itself, and needs the alignment.
  alignas(4) std::array<std::uint8_t, 512> received_{};
  StreamSender sender_{Endpoint::SerialToHost};
};

}  // namespace dseg::usb
