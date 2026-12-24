#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <span>

#include "chip/receive_ring.hpp"
#include "chip/uart.hpp"
#include "core/packet.hpp"

namespace dseg::board {

/// The serial port to the target, UART4.
///
/// It receives at any time. Its output shares the target's TDI pin, so it can send only while the
/// probe drives the target's debug lines and does not use JTAG.
class SerialPort {
 public:
  /// The most bytes that `send` takes at once: a packet from the host.
  static constexpr std::size_t kLongestSend = core::kLargestPacket;

  /// How the bytes go over the line, always with 8 data bits.
  struct Format {
    std::uint32_t hz = 115'200;
    chip::Uart::Frame frame;
    bool operator==(const Format&) const = default;
  };

  /// Whether UART4 can run at about this rate: from 550 bit/s to 2.25 Mbit/s.
  [[nodiscard]] static constexpr bool can_run_at(std::uint32_t hz) {
    return hz >= chip::kUart4Port.min_hz() && hz <= chip::kUart4Port.max_hz();
  }

  /// Starts receiving, in the format that `Format{}` is.
  SerialPort();
  ~SerialPort();
  SerialPort(const SerialPort&) = delete;
  SerialPort& operator=(const SerialPort&) = delete;

  /// Changes the format, with the rate closest to the one asked for. Garbles a byte on its way, so
  /// wait until nothing is being sent.
  void set_format(const Format& format);

  /// Whether bytes from the last `send` are still leaving.
  [[nodiscard]] bool sending() const;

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
  /// At the fastest rate this takes 18 ms to fill, and nothing empties it while the main loop is
  /// busy with a debugger's request. The longest takes 10 ms at the default clock.
  std::array<std::uint8_t, 4'096> received_{};
  std::array<std::uint8_t, kLongestSend> outgoing_{};
  chip::ReceiveRing ring_{chip::kUart4ReceiveDma, received_};
};

}  // namespace dseg::board
