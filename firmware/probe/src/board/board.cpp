#include "board/board.hpp"

#include "board/pins.hpp"
#include "chip/peripheral.hpp"
#include "platform.hpp"

namespace dseg::board {

using chip::PinMode;

void Board::start() {
  chip::kPinRemap.enable();
  chip::kPortA.enable();
  chip::kPortB.enable();
  chip::kPortC.enable();
  chip::kPortD.enable();

  // Levels before modes: an output starts at the level its latch already has.
  kTargetEnable.set_low();
  kDataOut.set_low();
  kTargetPower.set_low();
  kTargetResetDrive.set_low();
  kStatusLed.set_low();
  // The latch of a pulled input selects the pull's direction.
  kSwdClock.set_low();
  kSwdDataIn.set_high();
  kSwdDataOut.set_high();
  kJtagDataIn.set_high();

  kGpioA.configure_low(kPortALowIdle);
  kGpioB.configure_high(kPortBHighIdle);
  kTrace.configure(PinMode::PullUp);
  kTraceTwin.configure(PinMode::Floating);
  kTargetResetSense.configure(PinMode::Analog);
  kBootButton.configure(PinMode::PullUp);
  kTargetResetDrive.configure(PinMode::Output);
  kSerialOut.configure(PinMode::PullUp);
  kSerialIn.configure(PinMode::PullUp);
  kStatusLed.configure(PinMode::Output);
  kJtagReset.configure(PinMode::PullUp);
}

TargetDrive::TargetDrive() {
  // Idle levels are in place as pulls before the translators turn towards the target, and the
  // probe only drives a net once its translator has stopped doing so.
  kJtagReset.configure(PinMode::PullUp);
  kSwdClock.set_high();
  kTargetEnable.set_high();
  kJtagReset.set_high();
  kJtagReset.configure(PinMode::Output);
}

TargetDrive::~TargetDrive() {
  // The other way round: the pins let go first, then the translators turn. With their latches
  // high, the pins' pulls hold the idle levels in between, so the target sees no clock edge.
  kSwdClock.set_high();
  kSwdDataIn.set_high();
  kSwdDataOut.set_high();
  kGpioA.configure_low(Board::kPortALowIdle);
  kGpioB.configure_high(Board::kPortBHighIdle);
  kJtagReset.configure(PinMode::PullUp);
  kSerialOut.configure(PinMode::PullUp);
  kDataOut.set_low();
  kTargetEnable.set_low();
  kSwdClock.set_low();
}

void TargetReset::set_asserted(bool asserted) { kTargetResetDrive.set(asserted); }

bool TargetReset::asserted() { return kTargetResetDrive.is_high(); }

bool BootButton::held() {
  chip::kPortC.enable();
  kBootButton.configure(PinMode::PullUp);
  // Time for the pull-up to charge the wiring: about 4 ms at the 8 MHz the chip starts at.
  constexpr std::uint32_t kSettling = 10'000;
  platform::Cpu::spin(kSettling);
  const bool held = !kBootButton.is_high();
  chip::kPortC.reset();
  chip::kPortC.disable();
  return held;
}

}  // namespace dseg::board
