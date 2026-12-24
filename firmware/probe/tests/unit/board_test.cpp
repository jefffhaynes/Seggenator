#include "board/board.hpp"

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
