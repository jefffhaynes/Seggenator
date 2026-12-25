#include "boot/launcher.hpp"

#include <algorithm>
#include <cstdint>
#include <span>
#include <vector>

#include "boot/probe.hpp"
#include "boot/updater.hpp"
#include "chip/failed_starts.hpp"
#include "chip/fault_log.hpp"
#include "chip/handoff.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using boot::Image;
using boot::Launcher;
using boot::StayReason;
using simulator::BootingProbe;
using simulator::ChipReset;
using simulator::SampleImage;
using ResetKind = BootingProbe::ResetKind;

namespace {

class Scenario {
 public:
  /// A probe with an application that came through the bootloader, and so has a record.
  static void update(BootingProbe& probe, std::span<const std::uint8_t> image) {
    BootingProbe::prepare_flash();
    boot::Updater updater;
    REQUIRE(updater.write(0, image).has_value());
    REQUIRE(updater.finish().has_value());
    CHECK_THROWS_AS(chip::Handoff::restart_application(), ChipReset);
    probe.reset(ResetKind::Software);
  }
};

}  // namespace

TEST_CASE("without an application the bootloader stays") {
  BootingProbe probe;
  CHECK(probe.reset_and_start(ResetKind::PowerOn) == StayReason::Missing);
}

TEST_CASE("an application from a programmer has no record and starts") {
  BootingProbe probe;
  probe.flash().load(Image::kStart, SampleImage::make(5000));
  // `start` checks that the hardware is as after a reset, and that the watchdog runs.
  CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
  CHECK_FALSE(probe.reset_and_start(ResetKind::Pin).has_value());
}

TEST_CASE("something that is not an application for this place in flash does not start") {
  BootingProbe probe;
  // The beginning of the bootloader's own image: a jump, but its handlers are in the bootloader.
  auto image = SampleImage::make(5000);
  image[13] = 0x03;
  probe.flash().load(Image::kStart, image);
  CHECK(probe.reset_and_start(ResetKind::PowerOn) == StayReason::Missing);

  image = SampleImage::make(5000);
  image[0] = 0x13;
  probe.flash().load(Image::kStart, image);
  CHECK(probe.reset_and_start(ResetKind::PowerOn) == StayReason::Missing);

  // A program that does not state its length.
  image = SampleImage::make(5000);
  std::ranges::fill(std::span{image}.subspan(4, 4), std::uint8_t{0});
  probe.flash().load(Image::kStart, image);
  CHECK(probe.reset_and_start(ResetKind::PowerOn) == StayReason::Missing);
}

TEST_CASE("an application with a record starts until a single bit changes") {
  BootingProbe probe;
  probe.reset(ResetKind::PowerOn);
  Scenario::update(probe, SampleImage::make(5000));
  CHECK_FALSE(probe.start().has_value());
  CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());

  probe.flash().corrupt(Image::kStart + 4096);
  CHECK(probe.reset_and_start(ResetKind::PowerOn) == StayReason::Damaged);
  probe.flash().corrupt(Image::kStart + 4096);
  CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());

  for (const std::uint32_t word : {0U, 4U, 8U}) {
    probe.flash().corrupt(chip::Handoff::kImageRecord + word);
    CHECK(probe.reset_and_start(ResetKind::PowerOn) == StayReason::Damaged);
    probe.flash().corrupt(chip::Handoff::kImageRecord + word);
  }
}

TEST_CASE("the check of the largest application takes a small part of a second") {
  BootingProbe probe;
  probe.reset(ResetKind::PowerOn);
  Scenario::update(probe, SampleImage::make(Image::kLargest));
  const std::uint64_t before = probe.model().now();
  CHECK_FALSE(probe.start().has_value());
  // The chip runs at 8 MHz here.
  CHECK(probe.model().now() - before < 8'000'000 / 10);
}

TEST_CASE("the application's request holds the bootloader once") {
  BootingProbe probe;
  probe.flash().load(Image::kStart, SampleImage::make(5000));
  CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
  CHECK_THROWS_AS(chip::Handoff::enter_bootloader(), ChipReset);
  CHECK(probe.reset_and_start(ResetKind::Software) == StayReason::Requested);
  CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
}

TEST_CASE("the BOOT button holds the bootloader") {
  BootingProbe probe;
  probe.flash().load(Image::kStart, SampleImage::make(5000));
  probe.model().hold_boot_button();
  CHECK(probe.reset_and_start(ResetKind::PowerOn) == StayReason::Button);
}

TEST_CASE("an application that keeps failing is not started for ever") {
  BootingProbe probe;
  probe.flash().load(Image::kStart, SampleImage::make(5000));
  CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());

  // An application that clears the flags, as the C++ one does, or does not, as the Rust one.
  for (const bool clears_flags : {true, false}) {
    CAPTURE(clears_flags);
    for (const ResetKind kind : {ResetKind::Software, ResetKind::Watchdog}) {
      for (std::uint32_t failure = 1; failure < Launcher::kFailuresAllowed; ++failure) {
        if (clears_flags) {
          static_cast<void>(chip::FaultLog::take());
        }
        CHECK_FALSE(probe.reset_and_start(kind).has_value());
      }
      CHECK(probe.reset_and_start(kind) == StayReason::Failing);
      CHECK(probe.reset_and_start(kind) == StayReason::Failing);
      // Unplugging it gives it another chance.
      CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
    }
  }
}

TEST_CASE("failures do not add up once the application has proved itself") {
  BootingProbe probe;
  probe.flash().load(Image::kStart, SampleImage::make(5000));
  CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
  for (unsigned failure = 0; failure < 10; ++failure) {
    CHECK_FALSE(probe.reset_and_start(ResetKind::Software).has_value());
    static_cast<void>(chip::FaultLog::take());
    chip::BackupMemory memory;
    chip::FailedStarts::clear(memory);
  }
}

TEST_CASE("a new application starts with a clean slate") {
  BootingProbe probe;
  probe.flash().load(Image::kStart, SampleImage::make(5000));
  CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
  for (unsigned failure = 1; failure < Launcher::kFailuresAllowed; ++failure) {
    CHECK_FALSE(probe.reset_and_start(ResetKind::Watchdog).has_value());
  }
  REQUIRE(probe.reset_and_start(ResetKind::Watchdog) == StayReason::Failing);

  Scenario::update(probe, SampleImage::make(5000, 2));
  CHECK_FALSE(probe.start().has_value());
  static_cast<void>(chip::FaultLog::take());
  for (unsigned failure = 1; failure < Launcher::kFailuresAllowed; ++failure) {
    CHECK_FALSE(probe.reset_and_start(ResetKind::Watchdog).has_value());
  }
  CHECK(probe.reset_and_start(ResetKind::Watchdog) == StayReason::Failing);
}

TEST_CASE("the application still learns why the probe started and what went wrong before") {
  BootingProbe probe;
  probe.flash().load(Image::kStart, SampleImage::make(5000));
  CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
  CHECK(chip::FaultLog::take().cause == chip::ResetCause::PowerOn);
  CHECK_FALSE(probe.reset_and_start(ResetKind::Watchdog).has_value());
  CHECK(chip::FaultLog::take().cause == chip::ResetCause::Watchdog);

  CHECK_THROWS_AS(chip::FaultLog::record_and_restart(
                      {.kind = chip::FaultKind::Assertion, .address = 0x9000, .detail = 12}),
                  ChipReset);
  CHECK_FALSE(probe.reset_and_start(ResetKind::Software).has_value());
  const auto report = chip::FaultLog::take();
  CHECK(report.cause == chip::ResetCause::Software);
  CHECK(report.fault.address == 0x9000);
}
