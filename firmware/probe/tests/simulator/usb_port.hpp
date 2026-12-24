#pragma once

#include <cstdint>

namespace dseg::simulator {

/// What the chip's USB port is connected to, and the controller in between. Things happen there by
/// themselves as time passes, and the controller interrupts the program to say so.
class UsbPort {
 public:
  UsbPort() = default;
  UsbPort(const UsbPort&) = delete;
  UsbPort& operator=(const UsbPort&) = delete;
  virtual ~UsbPort() = default;

  /// Whether `advance` would do anything. Quick, because it is asked all the time.
  [[nodiscard]] virtual bool due(std::uint64_t now) const = 0;
  /// Does what has happened until `now`, a time in core clock cycles. It runs as an interrupt
  /// handler does, so never while interrupts are masked.
  virtual void advance(std::uint64_t now) = 0;
};

}  // namespace dseg::simulator
