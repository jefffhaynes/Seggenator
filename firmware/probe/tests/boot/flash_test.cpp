#include "chip/flash.hpp"

#include <algorithm>
#include <array>
#include <cstdint>

#include "chip/checksum.hpp"
#include "chip/clock_tree.hpp"
#include "chip/time.hpp"
#include "chip/watchdog.hpp"
#include "chip/write_protection.hpp"
#include "simulator/failure.hpp"
#include "simulator/probe_model.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using chip::ClockTree;
using chip::Flash;
using chip::FlashError;
using chip::FlashPage;
using chip::FlashSector;
using chip::WriteProtection;
using simulator::ProbeModel;

namespace {

/// A probe on which the bootloader has started the clocks.
class Updating {
 public:
  Updating() : installed_{model} {
    chip::Watchdog::start();
    REQUIRE(ClockTree::start(ClockTree::Speed::Update).has_value());
    chip::UpdateClock::start();
  }

  ProbeModel model;

 private:
  platform::InstalledMachine installed_;
};

constexpr std::uint32_t kControl = 0x4002'2010;
constexpr std::uint32_t kLoadedProtection = 0x4002'2020;

/// Which option byte is which.
constexpr std::size_t kReadProtection = 0;
constexpr std::size_t kUser = 1;
constexpr std::size_t kData = 2;
constexpr std::size_t kSectors0To7 = 4;
constexpr std::size_t kSectors8To15 = 5;
constexpr std::size_t kSectorsFrom24 = 7;
constexpr std::uint32_t kLocks = (1U << 7) | (1U << 15);

}  // namespace

TEST_CASE("nothing can name a piece of flash outside the application's part") {
  CHECK_FALSE(FlashSector::at(0).has_value());
  CHECK_FALSE(FlashSector::at(0x7000).has_value());
  CHECK(FlashSector::at(0x8000).has_value());
  CHECK_FALSE(FlashSector::at(0x8100).has_value());
  CHECK(FlashSector::at(0x1'F000).has_value());
  CHECK_FALSE(FlashSector::at(0x2'0000).has_value());

  CHECK_FALSE(FlashPage::at(0x7F00).has_value());
  CHECK(FlashPage::at(0x8100).has_value());
  CHECK_FALSE(FlashPage::at(0x8104).has_value());
  CHECK_FALSE(FlashPage::at(0x0800'8000).has_value());

  CHECK_FALSE(FlashSector::around(0x7FFF).has_value());
  CHECK(FlashSector::around(0x1'FF00)->address() == 0x1'F000);
}

static_assert(FlashSector::containing<0x1'FF00>().address() == 0x1'F000);

TEST_CASE("a page is erased with its sector, and then programmed") {
  Updating probe;
  Flash::PageData data{};
  std::ranges::generate(data, [value = std::uint8_t{0}] mutable { return value++; });
  const auto page = FlashPage::at(0x9100).value();
  const auto sector = FlashSector::around(0x9100).value();

  REQUIRE(Flash::program(page, data).has_value());
  CHECK(Flash::word(0x9100) == 0x0302'0100);
  CHECK(Flash::word(0x91FC) == 0xFFFE'FDFC);
  CHECK(Flash::word(0x9200) == Flash::kErased);
  CHECK((probe.model.read(kControl) & kLocks) == kLocks);

  REQUIRE(Flash::erase(sector).has_value());
  CHECK(Flash::word(0x9100) == Flash::kErased);
  REQUIRE(Flash::program(page, data).has_value());
  CHECK((probe.model.read(kControl) & kLocks) == kLocks);
}

TEST_CASE("a write-protected sector is reported and stays as it is") {
  Updating probe;
  probe.model.flash().set_option(kSectors8To15, 0b1111'1101);
  probe.model.flash().reset();
  CHECK(Flash::erase(FlashSector::at(0x8000).value()).has_value());
  CHECK(Flash::erase(FlashSector::at(0x9000).value()).error() == FlashError::Protected);
  CHECK(Flash::program(FlashPage::at(0x9000).value(), Flash::PageData{}).error() ==
        FlashError::Protected);
  CHECK(Flash::word(0x9000) == Flash::kErased);
}

TEST_CASE("a controller that never finishes is given up before the watchdog bites") {
  Updating probe;
  probe.model.flash().break_down();
  const FlashSector sector = FlashSector::at(0x8000).value();
  CHECK(Flash::erase(sector).error() == FlashError::Timeout);
  // Nothing may touch it from then on.
  CHECK(Flash::erase(sector).error() == FlashError::Locked);
}

TEST_CASE("the simulator refuses to change flash at the application's clock") {
  ProbeModel model;
  const platform::InstalledMachine installed{model};
  REQUIRE(ClockTree::start().has_value());
  CHECK_THROWS_AS(static_cast<void>(Flash::erase(FlashSector::at(0x8000).value()).has_value()),
                  simulator::Failure);
}

TEST_CASE("the bootloader's write protection keeps the other option bytes") {
  Updating probe;
  probe.model.flash().set_option(kUser, 0xDF);
  probe.model.flash().set_option(kData, 0x42);
  CHECK_FALSE(WriteProtection::covers_bootloader());

  REQUIRE(WriteProtection::cover_bootloader().has_value());
  CHECK(WriteProtection::covers_bootloader());
  // It counts from the next reset.
  CHECK((probe.model.read(kLoadedProtection) & 0xFF) == 0xFF);
  probe.model.flash().reset();
  CHECK((probe.model.read(kLoadedProtection) & 0xFF) == 0);

  CHECK(probe.model.flash().options_match());
  CHECK(probe.model.flash().option(kReadProtection) == 0xA5);
  CHECK(probe.model.flash().option(kUser) == 0xDF);
  CHECK(probe.model.flash().option(kData) == 0x42);
  CHECK(probe.model.flash().option(kSectors0To7) == 0);
  CHECK(probe.model.flash().option(kSectors8To15) == 0xFF);
}

TEST_CASE("protection of the application's sectors is taken off, and only that") {
  Updating probe;
  CHECK_FALSE(WriteProtection::blocks_application());
  probe.model.flash().set_option(kUser, 0xDF);
  probe.model.flash().set_option(kSectors0To7, 0);
  CHECK_FALSE(WriteProtection::blocks_application());

  for (const std::size_t sectors : {kSectors8To15, kSectorsFrom24}) {
    probe.model.flash().set_option(sectors, 0x7F);
    probe.model.flash().reset();
    CHECK(WriteProtection::blocks_application());
    CHECK_FALSE(WriteProtection::covers_bootloader());
    REQUIRE(WriteProtection::unblock_application().has_value());
    CHECK_FALSE(WriteProtection::blocks_application());
    CHECK(probe.model.flash().option(sectors) == 0xFF);
    probe.model.flash().reset();
  }
  CHECK(Flash::erase(FlashSector::at(0x8000).value()).has_value());
  CHECK(Flash::erase(FlashSector::at(0x1'F000).value()).has_value());
  CHECK(WriteProtection::covers_bootloader());
  CHECK(probe.model.flash().option(kReadProtection) == 0xA5);
  CHECK(probe.model.flash().option(kUser) == 0xDF);
}

TEST_CASE("a read-protected chip stays so, because making it readable would erase it") {
  Updating probe;
  Flash::PageData data{};
  const auto page = FlashPage::at(0x8000).value();
  REQUIRE(Flash::program(page, data).has_value());
  probe.model.flash().set_option(kReadProtection, 0x00);
  probe.model.flash().set_option(kSectors8To15, 0x00);
  probe.model.flash().reset();
  REQUIRE(WriteProtection::cover_bootloader().has_value());
  probe.model.flash().reset();
  CHECK(WriteProtection::covers_bootloader());
  CHECK_FALSE(WriteProtection::blocks_application());
  CHECK(probe.model.flash().option(kReadProtection) == 0x00);
  CHECK(Flash::word(page.address()) == 0);

  // A debugger has made it readable, and the chip has not been switched off since.
  probe.model.flash().set_option(kReadProtection, 0xA5);
  probe.model.flash().set_option(kSectors0To7, 0xFF);
  CHECK(WriteProtection::cover_bootloader().error() == FlashError::Protected);
  CHECK(Flash::word(page.address()) == 0);
}

TEST_CASE("the checksum unit gives the known value for a zero") {
  const Updating probe;
  {
    chip::Checksum checksum;
    checksum.add(0);
    CHECK(checksum.value() == 0xC704'DD7B);
  }
  const chip::Checksum again;
  CHECK(again.value() == 0xFFFF'FFFF);
}
