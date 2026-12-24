#include "board/board.hpp"

#include "chip/gpio.hpp"
#include "simulator/running_probe.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using chip::PinBank;
using chip::PinMode;
using simulator::RunningProbe;

TEST_CASE("a bank's word holds pin 0 in its lowest digit") {
  constexpr PinBank kBank{{
      PinMode::Analog,
      PinMode::Floating,
      PinMode::PullUp,
      PinMode::PullDown,
      PinMode::Output,
      PinMode::Alternate,
      PinMode::Analog,
      PinMode::Analog,
  }};
  CHECK(kBank.word() == 0x00B3'8840);
  CHECK(kBank.with(7, PinMode::Output).word() == 0x30B3'8840);
  CHECK(kBank.with(5, PinMode::Analog).word() == 0x0003'8840);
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
