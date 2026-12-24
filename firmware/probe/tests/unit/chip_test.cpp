#include <chrono>
#include <utility>

#include "chip/clock_tree.hpp"
#include "chip/fault_log.hpp"
#include "chip/handoff.hpp"
#include "chip/peripheral.hpp"
#include "chip/time.hpp"
#include "chip/watchdog.hpp"
#include "simulator/failure.hpp"
#include "simulator/running_probe.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using namespace std::chrono_literals;
using simulator::ChipReset;
using simulator::Failure;
using simulator::ProbeModel;
using simulator::RunningProbe;

TEST_CASE("the clocks run at the frequencies that the drivers count on") {
  using Bus = simulator::ClockModel::Bus;
  ProbeModel model;
  const platform::InstalledMachine installed{model};
  REQUIRE(chip::ClockTree::start().has_value());

  const simulator::ClockModel& clocks = model.clocks();
  CHECK(clocks.core_hz() == 144'000'000);
  CHECK(clocks.core_hz() / clocks.bus_cycles(Bus::Apb1) == 36'000'000);
  CHECK(clocks.core_hz() / clocks.bus_cycles(Bus::Apb2) == 72'000'000);
  CHECK(clocks.core_hz() / clocks.adc_cycles() == 12'000'000);
  CHECK(chip::ClockTree::kHclkHz == 144'000'000);
  CHECK(chip::ClockTree::kPclk1Hz == 36'000'000);
  CHECK(chip::ClockTree::kPclk2Hz == 72'000'000);

  chip::kUsbHighSpeed.enable();
  CHECK_NOTHROW(clocks.require_usb());
}

TEST_CASE("the bootloader's clocks suit both flash and USB") {
  ProbeModel model;
  const platform::InstalledMachine installed{model};
  REQUIRE(chip::ClockTree::start(chip::ClockTree::Speed::Update).has_value());
  CHECK(model.clocks().core_hz() == 96'000'000);
  CHECK(chip::ClockTree::kUpdateHclkHz == 96'000'000);
  chip::kUsbHighSpeed.enable();
  CHECK_NOTHROW(model.clocks().require_usb());
}

TEST_CASE("a crystal that does not start is reported while the watchdog is still patient") {
  ProbeModel model;
  const platform::InstalledMachine installed{model};
  model.break_crystal();
  const auto result = chip::ClockTree::start();
  REQUIRE_FALSE(result.has_value());
  CHECK(result.error() == chip::ClockError::Crystal);
  // The chip runs at 8 MHz until the clocks have started.
  CHECK(model.now() < 8'000'000);
}

TEST_CASE("so is a PLL that does not lock") {
  ProbeModel model;
  const platform::InstalledMachine installed{model};
  model.break_pll();
  const auto result = chip::ClockTree::start();
  REQUIRE_FALSE(result.has_value());
  CHECK(result.error() == chip::ClockError::Pll);
  CHECK(model.now() < 8'000'000);
}

TEST_CASE("a wait lasts as long as it says") {
  const RunningProbe probe;
  const auto start = probe.model.now();
  chip::CycleClock::wait(100us);
  const auto cycles = probe.model.now() - start;
  CHECK(cycles >= 14'400);
  CHECK(cycles < 14'400 + 2'000);
}

namespace {

class Silence {
 public:
  /// Lets `time` go by without feeding the watchdog.
  static void keep(chip::Deadline::Limit time) {
    const chip::Deadline deadline{time};
    while (!deadline.expired()) {
    }
  }
};

}  // namespace

TEST_CASE("the watchdog is patient for as long as the firmware counts on, and not much longer") {
  // Its oscillator may be half as fast again as usual, and the simulated one is.
  SUBCASE("patient") {
    const RunningProbe probe;
    CHECK_NOTHROW(Silence::keep(chip::Watchdog::kLongestSilence));
  }
  SUBCASE("not longer") {
    const RunningProbe probe;
    CHECK_THROWS_AS(Silence::keep(1500ms), Failure);
  }
}

TEST_CASE("a deadline whose length the program works out is never later than its limit") {
  const RunningProbe probe;
  constexpr chip::Deadline::Limit kLimit{100us};
  for (const auto& [time, expected] : {std::pair{40us, 5'760U}, {200us, 14'400U}, {1h, 14'400U}}) {
    CAPTURE(time.count());
    const auto start = probe.model.now();
    Silence::keep(kLimit.or_less(time));
    CHECK(probe.model.now() - start >= expected);
    CHECK(probe.model.now() - start < expected + 1'000);
  }
}

TEST_CASE("a long wait keeps the watchdog fed") {
  const RunningProbe probe;
  const auto start = probe.model.now();
  chip::CycleClock::wait(3s);
  CHECK(probe.model.now() - start >= 3 * std::uint64_t{chip::ClockTree::kHclkHz});
}

TEST_CASE("a fault survives the reset it causes, and is reported once") {
  RunningProbe probe;
  CHECK_THROWS_AS(chip::FaultLog::record_and_restart({
                      .kind = chip::FaultKind::Assertion,
                      .address = 0x0000'9ABC,
                      .detail = 1234,
                  }),
                  ChipReset);

  constexpr std::uint32_t kSoftwareAndPin = (1U << 28) | (1U << 26);
  probe.model.set_reset_flags(kSoftwareAndPin);
  const chip::StartReport report = chip::FaultLog::take();
  CHECK(report.cause == chip::ResetCause::Software);
  CHECK(report.fault.kind == chip::FaultKind::Assertion);
  CHECK(report.fault.address == 0x0000'9ABC);
  CHECK(report.fault.detail == 1234);

  CHECK(chip::FaultLog::take().fault.kind == chip::FaultKind::None);
}

TEST_CASE("the cause of a reset is told apart from the pin flag that every reset sets") {
  RunningProbe probe;
  constexpr std::uint32_t kPin = 1U << 26;
  probe.model.set_reset_flags((1U << 27) | kPin);
  CHECK(chip::FaultLog::take().cause == chip::ResetCause::PowerOn);
  probe.model.set_reset_flags((1U << 29) | kPin);
  CHECK(chip::FaultLog::take().cause == chip::ResetCause::Watchdog);
  probe.model.set_reset_flags(kPin);
  CHECK(chip::FaultLog::take().cause == chip::ResetCause::Pin);
}

TEST_CASE("a restart into the bootloader leaves its request and disturbs no fault") {
  const RunningProbe probe;
  CHECK_THROWS_AS(chip::Handoff::enter_bootloader(), ChipReset);
  CHECK(chip::BackupMemory{}.read(chip::BackupMemory::Slot::BootRequest) == 0xB007'DF00);
  CHECK(chip::FaultLog::take().fault.kind == chip::FaultKind::None);
}
