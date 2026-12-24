/// Pins and ports.
///
/// The debug engines switch pins between GPIO and SPI in the middle of a transaction, so every
/// operation here is one register access, apart from `Pin::configure`.

#pragma once

#include <cstdint>
#include <utility>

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

class Port {
 public:
  explicit constexpr Port(std::uint32_t base)
      : low_{base},
        high_{base + 0x04},
        input_{base + 0x08},
        latches_{base + 0x0C},
        set_{base + 0x10},
        clear_{base + 0x14} {}

  /// Configures one pin and leaves the others alone.
  void configure(std::uint8_t pin, PinMode mode) const;
  /// Holds the modes of `pin` and seven neighbours: see `PinBank`.
  [[nodiscard]] constexpr RawRegister mode_register(std::uint8_t pin) const {
    return pin < 8 ? low_ : high_;
  }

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
  friend class PinBank;

  Port port_;
  std::uint8_t number_;
  std::uint32_t mask_;
};

/// The modes of eight neighbouring pins of a port, 0 to 7 or 8 to 15. One register holds them, so
/// one write sets them all. A pull's direction is not part of it: the pin's output latch selects up
/// or down.
class PinBank {
 public:
  /// The bank that `pin` is in, with every pin analog.
  [[nodiscard]] static consteval PinBank around(Pin pin) {
    return PinBank{pin.port_.mode_register(pin.number_)};
  }

  /// This bank with one pin changed. Does not compile if the pin is in another one.
  [[nodiscard]] consteval PinBank with(Pin pin, PinMode mode) const {
    if (pin.port_.mode_register(pin.number_) != register_) {
      std::unreachable();
    }
    const unsigned shift = 4U * (pin.number_ % 8U);
    PinBank changed{*this};
    changed.word_ &= ~(0xFU << shift);
    changed.word_ |= field(mode) << shift;
    return changed;
  }

  /// Gives the pins these modes.
  [[gnu::always_inline]] void apply() const { register_.write(word_); }

  /// A pin's 4 bits in the register. The lowest pin has the lowest ones.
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
  explicit constexpr PinBank(RawRegister modes) : register_{modes} {}

  RawRegister register_;
  std::uint32_t word_ = 0;
};

}  // namespace dseg::chip
