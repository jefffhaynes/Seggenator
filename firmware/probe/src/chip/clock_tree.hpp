/// The clock tree, from the 12 MHz crystal.
///
/// | Clock                              | Frequency | Source        |
/// |------------------------------------|-----------|---------------|
/// | HSE                                | 12 MHz    | crystal Y1    |
/// | SYSCLK, HCLK, SysTick              | 144 MHz   | PLL, HSE x 12 |
/// | PCLK1 (SPI2, UART4)                | 36 MHz    | HCLK / 4      |
/// | PCLK2 (SPI1, USART1, ADC1)         | 72 MHz    | HCLK / 2      |
/// | ADC                                | 12 MHz    | PCLK2 / 6     |
/// | high-speed USB PHY reference       | 4 MHz     | HSE / 3       |
///
/// The bootloader runs the PLL at HSE x 8 instead, which makes HCLK 96 MHz: flash may only be
/// erased and programmed at 120 MHz or less. High-speed USB runs from a PLL of its own.
///
/// PCLK2 runs at half speed because the ADC's prescaler divides it by at most 8 and the ADC
/// may not be clocked above 14 MHz. SPI1 still reaches 36 MHz, the fastest SWD clock.
///
/// PCLK1 runs at a quarter because of JTAG. Its fastest safe clock is 18 MHz, which needs SPI2's
/// late sampling, and that is only sure to work at half of PCLK1 (see `Spi::start_late`).

#pragma once

#include <cstdint>
#include <expected>

namespace dseg::chip {

/// Which oscillator or switch never reported ready.
enum class ClockError : std::uint8_t { Crystal, Pll, Switch };

class ClockTree {
 public:
  static constexpr std::uint32_t kHclkHz = 144'000'000;
  static constexpr std::uint32_t kUpdateHclkHz = 96'000'000;
  static constexpr std::uint32_t kPclk1Hz = kHclkHz / 4;
  static constexpr std::uint32_t kPclk2Hz = kHclkHz / 2;

  enum class Speed : std::uint8_t {
    Full,    ///< `kHclkHz`
    Update,  ///< `kUpdateHclkHz`
  };

  /// Switches from the internal 8 MHz oscillator, which the chip starts on, to the tree above.
  /// The internal one keeps running, because writing flash needs it.
  [[nodiscard]] static std::expected<void, ClockError> start(Speed speed = Speed::Full);
};

}  // namespace dseg::chip
