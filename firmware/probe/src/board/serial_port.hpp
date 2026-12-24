#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <span>

#include "chip/receive_ring.hpp"

namespace dseg::board {

/// The serial port to the target, UART4: 8 data bits, no parity, one stop bit.
///
/// It receives at any time. Its output shares the target's TDI pin, so it can send only while the
/// probe drives the target's debug lines and does not use JTAG.
class SerialPort {
 public:
  /// The most bytes that `send` takes at once.
  static constexpr std::size_t kLongestSend = 512;

  /// Starts receiving, at 115,200 bit/s.
  SerialPort();
  ~SerialPort();
  SerialPort(const SerialPort&) = delete;
  SerialPort& operator=(const SerialPort&) = delete;

  /// Changes the rate to the closest one that UART4 can make, 550 bit/s to 2.25 Mbit/s. Garbles a
  /// byte on its way, so wait until nothing is being sent.
  static void set_rate(std::uint32_t hz);

  /// Whether bytes from the last `send` are still leaving.
  [[nodiscard]] static bool sending();

  /// Sends a copy of `data`. Only allowed while a `TargetDrive` lives, JTAG is not in use and
  /// nothing is being sent.
  void send(std::span<const std::uint8_t> data);

  /// How many bytes have arrived and not been read. If more arrive than there is room for, they are
  /// dropped.
  [[nodiscard]] std::size_t unread() { return ring_.unread(); }
  /// Moves the oldest of them to `out`, and returns the part of `out` that holds them.
  [[nodiscard]] std::span<std::uint8_t> read(std::span<std::uint8_t> out) {
    return ring_.read(out);
  }

 private:
  /// At the fastest rate this takes 4.5 ms to fill.
  std::array<std::uint8_t, 1024> received_{};
  std::array<std::uint8_t, kLongestSend> outgoing_{};
  chip::ReceiveRing ring_{chip::kUart4ReceiveDma, received_};
};

}  // namespace dseg::board
