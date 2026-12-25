/// Peripheral clocks and resets.

#pragma once

#include <cstdint>

#include "chip/register.hpp"

namespace dseg::chip {

/// One peripheral as the reset and clock controller (RCC) sees it: a bus, and a bit that has
/// the same position in the bus's clock enable and reset registers.
class Peripheral {
 public:
  enum class Bus : std::uint8_t { Ahb, Apb1, Apb2 };

  constexpr Peripheral(Bus bus, std::uint8_t bit) : bus_{bus}, mask_{1U << bit} {}

  /// Turns the peripheral's clock on. Its registers read as 0 and ignore writes until then.
  void enable() const;
  void disable() const;

  /// Puts the peripheral's registers back to their reset values.
  void reset() const;

 private:
  Bus bus_;
  std::uint32_t mask_;
};

inline constexpr Peripheral kDma1{Peripheral::Bus::Ahb, 0};
inline constexpr Peripheral kDma2{Peripheral::Bus::Ahb, 1};
inline constexpr Peripheral kChecksumUnit{Peripheral::Bus::Ahb, 6};
inline constexpr Peripheral kUsbHighSpeed{Peripheral::Bus::Ahb, 11};
inline constexpr Peripheral kTimer6{Peripheral::Bus::Apb1, 4};
inline constexpr Peripheral kSpi2{Peripheral::Bus::Apb1, 14};
inline constexpr Peripheral kUart4{Peripheral::Bus::Apb1, 19};
inline constexpr Peripheral kBackupInterface{Peripheral::Bus::Apb1, 27};
inline constexpr Peripheral kPowerInterface{Peripheral::Bus::Apb1, 28};
inline constexpr Peripheral kPinRemap{Peripheral::Bus::Apb2, 0};
inline constexpr Peripheral kPortA{Peripheral::Bus::Apb2, 2};
inline constexpr Peripheral kPortB{Peripheral::Bus::Apb2, 3};
inline constexpr Peripheral kPortC{Peripheral::Bus::Apb2, 4};
inline constexpr Peripheral kPortD{Peripheral::Bus::Apb2, 5};
inline constexpr Peripheral kAdc1{Peripheral::Bus::Apb2, 9};
inline constexpr Peripheral kSpi1{Peripheral::Bus::Apb2, 12};
inline constexpr Peripheral kUsart1{Peripheral::Bus::Apb2, 14};

}  // namespace dseg::chip
