#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>

#include "board/serial_port.hpp"
#include "core/packet.hpp"
#include "usb/stream_sender.hpp"

namespace dseg::usb {

/// The serial port as the host sees it: a modem of the CDC class, which every system has a driver
/// for.
class SerialInterface {
 public:
  using Format = board::SerialPort::Format;

  /// Bytes from the host. They stay until `take_next`.
  [[nodiscard]] std::span<const std::uint8_t> received() const {
    return std::span{received_}.first(received_length_);
  }
  /// Drops them and lets the next ones in.
  void take_next();

  /// The bytes to the host.
  [[nodiscard]] StreamSender& sender() { return sender_; }

  /// The format the host has chosen for what comes after the bytes that it sent before, if it has
  /// done so since the last call and those have been taken. Call this before `received`.
  [[nodiscard]] std::optional<Format> take_format();

  // What the USB stack reports.

  /// The host has configured the device: open the endpoints.
  [[nodiscard]] bool opened(std::uint16_t max_packet_size);
  void data_arrived(std::size_t length);
  /// The host has made the endpoint for its bytes start over. Those that have arrived stay.
  void receiver_restarted();
  /// The bus was reset. Whatever was under way is gone.
  void reset();

  /// The format as it goes over USB.
  [[nodiscard]] std::span<const std::uint8_t> line_coding() const { return line_coding_; }
  /// Where the host's choice of another one goes. Empty, so that half of one makes no sense.
  [[nodiscard]] std::span<std::uint8_t> room_for_line_coding() {
    offered_line_coding_ = {};
    return offered_line_coding_;
  }
  /// The host has made its choice. False, and nothing changes, if the port can't do it.
  [[nodiscard]] bool accept_line_coding();

 private:
  using LineCoding = std::array<std::uint8_t, 7>;

  /// Nothing if the port can't do it.
  [[nodiscard]] static std::optional<Format> decode(const LineCoding& coding);

  void listen();
  /// Drops the bytes in `received_`. What came after them is next then.
  void forget_received();

  /// 115,200 bit/s, as four bytes, then one stop bit, no parity and 8 data bits: `Format{}`.
  alignas(4) LineCoding line_coding_{0x00, 0xC2, 0x01, 0x00, 0, 0, 8};
  alignas(4) LineCoding offered_line_coding_{};
  /// What the port has to change to before it sends the bytes in `received_`, and what after them.
  std::optional<Format> next_format_;
  std::optional<Format> following_format_;

  bool listening_ = false;
  std::uint16_t max_packet_size_ = 0;
  std::size_t received_length_ = 0;
  /// The USB controller writes here by itself, and needs the alignment.
  alignas(4) std::array<std::uint8_t, core::kLargestPacket> received_{};
  /// Enough for 1.8 Mbit/s while a debugger sends the longest requests at the default clock.
  alignas(4) std::array<std::uint8_t, 2'048> outgoing_{};
  StreamSender sender_{Endpoint::SerialToHost, outgoing_};
};

}  // namespace dseg::usb
