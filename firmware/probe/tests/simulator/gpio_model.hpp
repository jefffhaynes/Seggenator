#pragma once

#include <array>
#include <cstddef>
#include <cstdint>

#include "chip/gpio.hpp"

namespace dseg::simulator {

/// The registers of one GPIO port.
class GpioModel {
 public:
  /// Every register but the input levels, which depend on what is connected.
  [[nodiscard]] std::uint32_t read(std::uint32_t offset) const;
  void write(std::uint32_t offset, std::uint32_t value);

  [[nodiscard]] chip::PinMode mode(std::size_t pin) const;

  /// The output latch: the level of an output, or the direction of a pull.
  [[nodiscard]] bool latch(std::size_t pin) const { return ((latches_ >> pin) & 1) != 0; }

  bool operator==(const GpioModel&) const = default;

 private:
  /// As after a reset: every pin a floating input.
  std::array<std::uint32_t, 2> configuration_{0x4444'4444, 0x4444'4444};
  std::uint32_t latches_ = 0;
};

}  // namespace dseg::simulator
