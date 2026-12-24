#include <chrono>

#include "chip/clock_tree.hpp"
#include "chip/fault_log.hpp"
#include "chip/handoff.hpp"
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

TEST_CASE("the clocks start") {
  ProbeModel model;
  const platform::InstalledMachine installed{model};
  CHECK(chip::ClockTree::start().has_value());

  // Drivers work out their clocks from the constants, so the registers have to say the same.
  constexpr std::uint32_t kConfiguration = 0x4002'1004;
  const std::uint32_t configuration = platform::Bus::read(kConfiguration);
  const auto bus_hz = [configuration](unsigned lowest_bit) {
    const std::uint32_t divider = (configuration >> lowest_bit) & 0b111;
    return chip::ClockTree::kHclkHz >> (divider < 0b100 ? 0 : divider - 0b011);
  };
  CHECK(bus_hz(8) == chip::ClockTree::kPclk1Hz);
  CHECK(bus_hz(11) == chip::ClockTree::kPclk2Hz);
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

TEST_CASE("a wait lasts as long as it says") {
  const RunningProbe probe;
  const auto start = probe.model.now();
  chip::CycleClock::wait(100us);
  const auto cycles = probe.model.now() - start;
  CHECK(cycles >= 14'400);
  CHECK(cycles < 14'400 + 2'000);
}

TEST_CASE("the watchdog catches a wait that does not feed it") {
  const RunningProbe probe;
  CHECK_THROWS_AS(chip::CycleClock::wait(1100ms), Failure);
}

TEST_CASE("a long wait through the watchdog keeps it fed") {
  const RunningProbe probe;
  const auto start = probe.model.now();
  chip::Watchdog::wait(3s);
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
  CHECK(chip::BackupMemory::read(chip::BackupMemory::Slot::BootRequest) == 0xB007'DF00);
  CHECK(chip::FaultLog::take().fault.kind == chip::FaultKind::None);
}
