#pragma once

#include <algorithm>
#include <cstdint>
#include <optional>

#include "chip/clock_tree.hpp"
#include "chip/spi.hpp"

namespace dseg::debug {

/// The clock of a debug wire: the fastest one at or below what the host asked for. An SPI makes
/// it where it can. Single bits, and clocks too slow for the SPI, are timed by busy-waiting.
class WireClock {
 public:
  static constexpr std::uint32_t kMinHz = 1'000;

  /// What an SPI can make of the bus clock that feeds it.
  struct Source {
    std::uint32_t bus_hz;
    /// The fastest clock allowed, `bus_hz` divided by a power of two.
    std::uint32_t max_hz;

    /// The slowest clock the SPI can make.
    [[nodiscard]] constexpr std::uint32_t min_hz() const { return bus_hz >> kMaxExponent; }
  };

  constexpr WireClock(const Source& source, std::uint32_t hz)
      : hz_{std::clamp(hz, kMinHz, source.max_hz)} {
    if (hz_ >= source.min_hz()) {
      chip::Spi::Divider divider{1};
      while ((source.bus_hz >> divider.exponent) > hz_) {
        ++divider.exponent;
      }
      hz_ = source.bus_hz >> divider.exponent;
      divider_ = divider;
    }
    // Pin accesses take up a part of each half period.
    constexpr std::uint32_t kPinCycles = 6;
    const std::uint32_t half_period = chip::ClockTree::kHclkHz / (2 * hz_);
    half_period_ = half_period > kPinCycles ? spins(half_period - kPinCycles) : 0;
  }

  [[nodiscard]] constexpr std::uint32_t hz() const { return hz_; }
  /// The SPI's divider, or nothing when the clock is too slow for it.
  [[nodiscard]] constexpr std::optional<chip::Spi::Divider> divider() const { return divider_; }
  /// What to give `Cpu::spin` for half a period, less the time that the pin accesses take.
  [[nodiscard]] constexpr std::uint32_t half_period() const { return half_period_; }

  /// What to give `Cpu::spin` for at least this many core clock cycles.
  [[nodiscard]] static constexpr std::uint32_t spins(std::uint32_t cycles) {
    constexpr std::uint32_t kSpinCycles = 3;
    return (cycles + kSpinCycles - 1) / kSpinCycles;
  }

 private:
  static constexpr unsigned kMaxExponent = 8;

  std::uint32_t hz_;
  std::optional<chip::Spi::Divider> divider_;
  std::uint32_t half_period_ = 0;
};

}  // namespace dseg::debug
