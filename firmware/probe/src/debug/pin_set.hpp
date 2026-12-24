#pragma once

#include <cstdint>

namespace dseg::debug {

/// The target's lines as CMSIS-DAP numbers them, a bit for each: their levels, or a choice of
/// them.
class PinSet {
 public:
  explicit constexpr PinSet(unsigned bits) : bits_{static_cast<std::uint8_t>(bits)} {}

  static constexpr unsigned kClock = 1U << 0;        ///< SWCLK, TCK
  static constexpr unsigned kData = 1U << 1;         ///< SWDIO, TMS
  static constexpr unsigned kJtagDataOut = 1U << 2;  ///< TDI
  static constexpr unsigned kJtagDataIn = 1U << 3;   ///< TDO
  static constexpr unsigned kJtagReset = 1U << 5;    ///< nTRST
  static constexpr unsigned kReset = 1U << 7;        ///< nRESET

  [[nodiscard]] constexpr std::uint8_t bits() const { return bits_; }
  [[nodiscard]] constexpr bool has(unsigned pin) const { return (bits_ & pin) != 0; }

  /// The pins that are in both.
  [[nodiscard]] constexpr PinSet both(PinSet other) const {
    return PinSet{static_cast<unsigned>(bits_ & other.bits_)};
  }
  /// The pins that are in either.
  [[nodiscard]] constexpr PinSet either(PinSet other) const {
    return PinSet{static_cast<unsigned>(bits_ | other.bits_)};
  }
  /// Whether the pins in `chosen` have the same levels in both.
  [[nodiscard]] constexpr bool matches(PinSet other, PinSet chosen) const {
    return ((bits_ ^ other.bits_) & chosen.bits_) == 0;
  }

 private:
  std::uint8_t bits_;
};

}  // namespace dseg::debug
