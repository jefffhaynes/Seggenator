#pragma once

#include "board/pins.hpp"
#include "chip/gpio.hpp"

namespace dseg::board {

/// The board as a whole.
class Board {
 public:
  /// Pins 0 to 7 of port A while no debug session runs. U4 and U5 drive the SWD nets from the
  /// target's side then, so all three pins are inputs.
  static constexpr chip::PinBank kPortALowIdle{{
      chip::PinMode::Analog,    // not bonded
      chip::PinMode::Analog,    // kTargetSupplySenseTwin
      chip::PinMode::Analog,    // not bonded
      chip::PinMode::Analog,    // not bonded
      chip::PinMode::Analog,    // kTargetSupplySense
      chip::PinMode::PullDown,  // kSwdClock
      chip::PinMode::PullUp,    // kSwdDataIn
      chip::PinMode::PullUp,    // kSwdDataOut
  }};

  /// Pins 8 to 15 of port B outside JTAG: the three control outputs, and the JTAG pins as
  /// inputs because U4 and U6 may be driving their nets.
  static constexpr chip::PinBank kPortBHighIdle{{
      chip::PinMode::Analog,    // not bonded
      chip::PinMode::Analog,    // not bonded
      chip::PinMode::Output,    // kTargetEnable
      chip::PinMode::Output,    // kDataOut
      chip::PinMode::Output,    // kTargetPower
      chip::PinMode::Floating,  // kJtagClock
      chip::PinMode::PullUp,    // kJtagDataIn
      chip::PinMode::Floating,  // kJtagDataOut
  }};

  /// Puts every pin in its safe state: the probe drives nothing on the target, target power is
  /// off, and the target's reset is released. The board's pull resistors hold the same levels
  /// while the chip is in reset, so nothing glitches.
  static void start();
};

/// The right to drive the target's debug lines. While it lives, the translators point at the
/// target; when it goes, every line is the target's again. Target power and reset are not part
/// of it.
class TargetDrive {
 public:
  TargetDrive();
  ~TargetDrive();
  TargetDrive(const TargetDrive&) = delete;
  TargetDrive& operator=(const TargetDrive&) = delete;
};

/// The target's nRESET line. The probe lets go of it when this goes.
class TargetReset {
 public:
  TargetReset() = default;
  ~TargetReset() { set_asserted(false); }
  TargetReset(const TargetReset&) = delete;
  TargetReset& operator=(const TargetReset&) = delete;

  /// Pulls the line low, or lets go of it.
  void set_asserted(bool asserted);
};

/// The BOOT button.
class BootButton {
 public:
  /// Whether somebody holds it down. For before `Board::start`: it borrows the button's port and
  /// leaves it as a reset does.
  [[nodiscard]] static bool held();
};

/// The blue status LED.
class StatusLed {
 public:
  // Both need `Board::start`.
  static void turn_on() { kStatusLed.set_high(); }
  static void turn_off() { kStatusLed.set_low(); }
};

}  // namespace dseg::board
