/// Pins and ports.
///
/// The debug engines switch pins between GPIO and SPI in the middle of a transaction, so every
/// operation here is one register access, apart from `Pin::configure`.

#pragma once

#include <array>
#include <cstddef>
#include <cstdint>

#include "chip/register.hpp"

namespace dseg::chip {

enum class PinMode : std::uint8_t {
  Analog,     ///< Digital input off: for ADC pins and pins the package leaves unconnected.
  Floating,   ///< Input, no pull.
  PullUp,     ///< Input, about 40 kOhm to 3.3 V.
  PullDown,   ///< Input, about 40 kOhm to ground.
  Output,     ///< Push-pull, 50 MHz edge rate.
  Alternate,  ///< Push-pull, driven by a peripheral, 50 MHz edge rate.
};

/// The modes of eight neighbouring pins, which one register holds: pins 0 to 7 or 8 to 15 of a
/// port. A pull's direction is not part of it: the pin's output latch selects up or down.
class PinBank {
 public:
  explicit constexpr PinBank(const std::array<PinMode, 8>& modes) {
    for (std::size_t pin = 0; pin < modes.size(); ++pin) {
      word_ |= field(modes[pin]) << (4 * pin);
    }
  }

  /// This bank with one pin changed.
  [[nodiscard]] constexpr PinBank with(std::size_t pin, PinMode mode) const {
    PinBank changed{*this};
    changed.word_ &= ~(0xFU << (4 * pin));
    changed.word_ |= field(mode) << (4 * pin);
    return changed;
  }

  [[nodiscard]] constexpr std::uint32_t word() const { return word_; }

  /// A pin's 4-bit field in its configuration register.
  [[nodiscard]] static constexpr std::uint32_t field(PinMode mode) {
    switch (mode) {
      case PinMode::Analog:
        return 0x0;
      case PinMode::Floating:
        return 0x4;
      case PinMode::PullUp:
      case PinMode::PullDown:
        return 0x8;
      case PinMode::Output:
        return 0x3;
      case PinMode::Alternate:
        return 0xB;
    }
    return 0x0;
  }

 private:
  std::uint32_t word_ = 0;
};

class Port {
 public:
  explicit constexpr Port(std::uint32_t base)
      : low_{base},
        high_{base + 0x04},
        input_{base + 0x08},
        latches_{base + 0x0C},
        set_{base + 0x10},
        clear_{base + 0x14} {}

  /// Configures pins 0 to 7 at once.
  [[gnu::always_inline]] void configure_low(PinBank bank) const { low_.write(bank.word()); }
  /// Configures pins 8 to 15 at once.
  [[gnu::always_inline]] void configure_high(PinBank bank) const { high_.write(bank.word()); }
  /// Configures one pin and leaves the others alone.
  void configure(std::uint8_t pin, PinMode mode) const;

  [[gnu::always_inline]] void set(std::uint32_t pins) const { set_.write(pins); }
  [[gnu::always_inline]] void clear(std::uint32_t pins) const { clear_.write(pins); }
  [[nodiscard, gnu::always_inline]] std::uint32_t levels() const { return input_.read(); }
  /// What `set` and `clear` have left, whatever the pins' modes.
  [[nodiscard, gnu::always_inline]] std::uint32_t latches() const { return latches_.read(); }

 private:
  RawRegister low_;
  RawRegister high_;
  RawRegister input_;
  RawRegister latches_;
  RawRegister set_;
  RawRegister clear_;
};

inline constexpr Port kGpioA{0x4001'0800};
inline constexpr Port kGpioB{0x4001'0C00};
inline constexpr Port kGpioC{0x4001'1000};
inline constexpr Port kGpioD{0x4001'1400};

class Pin {
 public:
  constexpr Pin(Port port, std::uint8_t number)
      : port_{port}, number_{number}, mask_{1U << number} {}

  /// Sets the mode and, for a pulled input, the output latch that selects the pull's direction.
  void configure(PinMode mode) const;

  [[gnu::always_inline]] void set_high() const { port_.set(mask_); }
  [[gnu::always_inline]] void set_low() const { port_.clear(mask_); }
  [[gnu::always_inline]] void set(bool high) const {
    if (high) {
      set_high();
    } else {
      set_low();
    }
  }
  [[nodiscard, gnu::always_inline]] bool is_high() const { return (port_.levels() & mask_) != 0; }
  /// Whether the pin was last set high, also while a peripheral has it.
  [[nodiscard, gnu::always_inline]] bool set_to_high() const {
    return (port_.latches() & mask_) != 0;
  }

 private:
  Port port_;
  std::uint8_t number_;
  std::uint32_t mask_;
};

}  // namespace dseg::chip
