#pragma once

#include "board/pins.hpp"
#include "chip/gpio.hpp"

namespace dseg::board {

/// The board as a whole.
class Board {
 public:
  /// Pins 0 to 7 of port A while no debug session runs. U4 and U5 drive the SWD nets from the
  /// target's side then, so all three pins are inputs.
  static constexpr chip::PinBank kPortALowIdle =
      chip::PinBank::around(kSwdClock)
          .with(kTargetSupplySenseTwin, chip::PinMode::Analog)
          .with(kTargetSupplySense, chip::PinMode::Analog)
          .with(kSwdClock, chip::PinMode::PullDown)
          .with(kSwdDataIn, chip::PinMode::PullUp)
          .with(kSwdDataOut, chip::PinMode::PullUp);

  /// Pins 8 to 15 of port B outside JTAG: the three control outputs, and the JTAG pins as
  /// inputs because U4 and U6 may be driving their nets.
  static constexpr chip::PinBank kPortBHighIdle = chip::PinBank::around(kTargetEnable)
                                                      .with(kTargetEnable, chip::PinMode::Output)
                                                      .with(kDataOut, chip::PinMode::Output)
                                                      .with(kTargetPower, chip::PinMode::Output)
                                                      .with(kJtagClock, chip::PinMode::Floating)
                                                      .with(kJtagDataIn, chip::PinMode::PullUp)
                                                      .with(kJtagDataOut, chip::PinMode::Floating);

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

/// The blue status LED. It goes out when this goes.
class StatusLed {
 public:
  StatusLed() = default;
  ~StatusLed() { set(false); }
  StatusLed(const StatusLed&) = delete;
  StatusLed& operator=(const StatusLed&) = delete;

  void set(bool on) { kStatusLed.set(on); }
};

}  // namespace dseg::board
