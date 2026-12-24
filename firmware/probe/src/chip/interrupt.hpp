#pragma once

#include <cstdint>

#include "chip/register.hpp"

namespace dseg::chip {

/// One line of the interrupt controller, by its number in the vector table.
class Interrupt {
 public:
  explicit constexpr Interrupt(std::uint8_t number) : number_{number} {}

  [[nodiscard]] constexpr std::uint8_t number() const { return number_; }

  /// Lets the interrupt through to its handler, which `InterruptTable` names.
  void enable() const {
    constexpr std::uint32_t kFirstEnable = 0xE000'E100;
    RawRegister{kFirstEnable + (4U * (number_ / 32U))}.write(1U << (number_ % 32U));
  }

 private:
  std::uint8_t number_;
};

}  // namespace dseg::chip
