#pragma once

#include <cstdint>
#include <expected>

#include "chip/peripheral.hpp"
#include "chip/register.hpp"

namespace dseg::chip {

enum class SpiError : std::uint8_t {
  Timeout,  ///< The peripheral did not finish a byte in many times the longest a byte can take.
};

/// An SPI peripheral as the master of a mode 3 bus (clock idles high, data changes on the
/// falling edge and is sampled on the rising edge), least significant bit first, in bytes. That
/// is also how SWD and JTAG use their clocks.
class Spi {
 public:
  /// The bus clock divided by 2 to the power of `exponent`, 1 to 8.
  struct Divider {
    std::uint8_t exponent;
    bool operator==(const Divider&) const = default;
  };
  static constexpr Divider kFastest{1};

  constexpr Spi(std::uint32_t base, Peripheral peripheral)
      : peripheral_{peripheral},
        control_{base},
        status_{base + 0x08},
        data_{base + 0x0C},
        high_speed_{base + 0x24} {}

  /// Turns the peripheral on with this clock. Works while it runs, too.
  void start(Divider divider) const { start(divider, kNormalSampling); }

  /// Turns the peripheral on with its fastest clock, half of the bus clock, and samples each bit
  /// half a clock after the rising edge instead of on it. For answers that arrive late.
  ///
  /// The chip can do that at slower clocks, too, but there it depends on the lot that the chip is
  /// from. According to the reference manual (V2.5, sections 20.4.1 and 20.4.10), early lots then
  /// sample normally, and recent ones divide the bus clock by 2 to 9 instead of 2 to 256, which
  /// would make a slow clock many times too fast. At half of the bus clock all of them agree.
  void start_late() const { start(kFastest, kLateSampling); }
  /// Turns the peripheral off, whatever state it is in.
  void stop() const;

  /// The most bytes in one exchange.
  static constexpr unsigned kMaxExchange = 4;
  /// Sends the low `count` bytes of `out`, 1 to `kMaxExchange`, and returns the bytes received
  /// meanwhile.
  ///
  /// Masks interrupts for that long. A second byte is always in flight, so an interrupt that
  /// lasted longer than a byte would let the receive buffer overrun and lose part of the answer.
  [[nodiscard]] std::expected<std::uint32_t, SpiError> exchange(std::uint32_t out,
                                                                unsigned count) const;

 private:
  enum class Flag : std::uint8_t { ReceiveReady = 0x01, TransmitEmpty = 0x02, Busy = 0x80 };

  // What the high-speed register can hold.
  static constexpr std::uint32_t kNormalSampling = 0;
  static constexpr std::uint32_t kLateSampling = 1;

  void start(Divider divider, std::uint32_t sampling) const;
  [[nodiscard]] bool wait_for(Flag flag, bool level) const;

  Peripheral peripheral_;
  RawRegister control_;
  RawRegister status_;
  RawRegister data_;
  RawRegister high_speed_;
};

/// On APB2. Drives SWD.
inline constexpr Spi kSpi1Bus{0x4001'3000, kSpi1};
/// On APB1. Drives JTAG.
inline constexpr Spi kSpi2Bus{0x4000'3800, kSpi2};

}  // namespace dseg::chip
