#include "board/board.hpp"

#include <array>

#include "chip/gpio.hpp"
#include "simulator/running_probe.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using chip::PinBank;
using chip::PinMode;
using simulator::RunningProbe;

TEST_CASE("a bank changes the pins it names, and makes the others of its eight analog") {
  const RunningProbe probe;
  constexpr PinBank kBank = PinBank::around(board::kTargetEnable)
                                .with(board::kDataOut, PinMode::Alternate)
                                .with(board::kTargetPower, PinMode::Output)
                                .with(board::kJtagClock, PinMode::PullUp)
                                .with(board::kJtagDataOut, PinMode::PullUp)
                                .with(board::kJtagDataOut, PinMode::Floating);
  // Each pin has a digit, and the lowest one that of pin 8, which has no name.
  constexpr std::uint32_t kPortBHigh = 0x4001'0C04;
  constexpr std::uint32_t kPortBLow = 0x4001'0C00;
  const std::uint32_t low = platform::Bus::read(kPortBLow);
  kBank.apply();
  CHECK(platform::Bus::read(kPortBHigh) == 0x4083'B000);
  CHECK(platform::Bus::read(kPortBLow) == low);
}

TEST_CASE("the board starts without touching the target") {
  const RunningProbe probe;
  CHECK_FALSE(probe.model.drives_target());
  CHECK(probe.model.target_clocks() == 0);
}

TEST_CASE("every pin idles as the board needs it, before a session and after one") {
  struct Idle {
    unsigned port;
    unsigned pin;
    PinMode mode;
  };
  constexpr unsigned kA = 0;
  constexpr unsigned kB = 1;
  constexpr unsigned kC = 2;
  constexpr unsigned kD = 3;
  constexpr std::array kIdle{
      // The probe's side of the debug lines, which the translators drive now.
      Idle{.port = kA, .pin = 5, .mode = PinMode::PullDown},
      Idle{.port = kA, .pin = 6, .mode = PinMode::PullUp},
      Idle{.port = kA, .pin = 7, .mode = PinMode::PullUp},
      Idle{.port = kB, .pin = 13, .mode = PinMode::Floating},
      Idle{.port = kB, .pin = 14, .mode = PinMode::PullUp},
      Idle{.port = kB, .pin = 15, .mode = PinMode::Floating},
      Idle{.port = kD, .pin = 2, .mode = PinMode::PullUp},
      // The serial lines and trace.
      Idle{.port = kC, .pin = 10, .mode = PinMode::PullUp},
      Idle{.port = kC, .pin = 11, .mode = PinMode::PullUp},
      Idle{.port = kA, .pin = 8, .mode = PinMode::PullUp},
      Idle{.port = kC, .pin = 9, .mode = PinMode::Floating},
      // Voltages.
      Idle{.port = kA, .pin = 1, .mode = PinMode::Analog},
      Idle{.port = kA, .pin = 4, .mode = PinMode::Analog},
      Idle{.port = kC, .pin = 2, .mode = PinMode::Analog},
      // What only the probe drives: the translators, the target's supply and reset, and the LED.
      Idle{.port = kB, .pin = 10, .mode = PinMode::Output},
      Idle{.port = kB, .pin = 11, .mode = PinMode::Output},
      Idle{.port = kB, .pin = 12, .mode = PinMode::Output},
      Idle{.port = kC, .pin = 8, .mode = PinMode::Output},
      Idle{.port = kC, .pin = 12, .mode = PinMode::Output},
      // The BOOT button.
      Idle{.port = kC, .pin = 3, .mode = PinMode::PullUp},
  };
  const RunningProbe probe;
  SUBCASE("before") {}
  SUBCASE("after") { const board::TargetDrive drive; }
  for (const Idle& idle : kIdle) {
    CAPTURE(idle.port);
    CAPTURE(idle.pin);
    CHECK(probe.model.pin_mode(idle.port, idle.pin) == idle.mode);
  }
}

TEST_CASE("the status LED is out until it is lit, and again once its object goes") {
  const RunningProbe probe;
  const auto lit = [&] { return probe.model.pin_level(2, 12); };
  CHECK_FALSE(lit());
  {
    board::StatusLed led;
    led.set(true);
    CHECK(lit());
  }
  CHECK_FALSE(lit());
}

TEST_CASE("driving the target ends when the object that stands for it goes") {
  const RunningProbe probe;
  {
    const board::TargetDrive drive;
    CHECK(probe.model.drives_target());
  }
  CHECK_FALSE(probe.model.drives_target());
  CHECK(probe.model.target_clocks() == 0);
}

TEST_CASE("the target's reset is pulled until it is released, or until its object goes") {
  const RunningProbe probe;
  {
    board::TargetReset reset;
    CHECK_FALSE(probe.model.holds_target_reset());
    reset.set_asserted(true);
    CHECK(probe.model.holds_target_reset());
    reset.set_asserted(false);
    CHECK_FALSE(probe.model.holds_target_reset());
    reset.set_asserted(true);
  }
  CHECK_FALSE(probe.model.holds_target_reset());
}
