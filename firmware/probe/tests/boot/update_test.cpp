/// The whole bootloader, on the simulated probe, updated by a host that does what `dfu-util` does.

#include <algorithm>
#include <chrono>
#include <cstdint>
#include <span>
#include <string>
#include <vector>

#include "boot/bootloader.hpp"
#include "boot/descriptors.hpp"
#include "boot/dfu_host.hpp"
#include "boot/probe.hpp"
#include "boot/updater.hpp"
#include "chip/clock_tree.hpp"
#include "chip/handoff.hpp"
#include "chip/write_protection.hpp"
#include "core/byte_io.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using namespace std::chrono_literals;
using boot::Bootloader;
using boot::Descriptors;
using boot::StayReason;
using core::ByteReader;
using simulator::BootingProbe;
using simulator::ChipReset;
using simulator::DfuHost;
using simulator::SampleImage;
using ResetKind = BootingProbe::ResetKind;

namespace {

// States and statuses from the DFU 1.1 specification.
constexpr std::uint8_t kIdle = 2;
constexpr std::uint8_t kDownloadIdle = 5;
constexpr std::uint8_t kManifestSync = 6;
constexpr std::uint8_t kManifest = 7;
constexpr std::uint8_t kError = 10;
constexpr std::uint8_t kOk = 0x00;
constexpr std::uint8_t kErrorTarget = 0x01;
constexpr std::uint8_t kErrorErase = 0x04;
constexpr std::uint8_t kErrorNotDone = 0x09;

/// A bootloader that has stayed, plugged into a host.
class Update {
 public:
  Update(BootingProbe& probe, StayReason reason)
      : probe_{probe}, bootloader_{reason}, host{[this] { bootloader_.poll(); }} {
    bootloader_.start();
    probe_.model().clocks().require_usb();
    host.reset_bus();
    REQUIRE(host.configure());
  }

  struct Status {
    std::uint8_t status;
    std::uint32_t wait_ms;
    std::uint8_t state;
  };

  Status status() {
    const auto answer = host.read({.type = 0xA1, .request = 3, .value = 0, .index = 0}, 6).value();
    REQUIRE(answer.size() == 6);
    return {
        .status = answer[0],
        .wait_ms = answer[1] | (std::uint32_t{answer[2]} << 8) | (std::uint32_t{answer[3]} << 16),
        .state = answer[4],
    };
  }

  bool send(std::uint16_t block, std::span<const std::uint8_t> data) {
    return host.write({.type = 0x21, .request = 1, .value = block, .index = 0}, data);
  }

  bool clear_status() { return host.write({.type = 0x21, .request = 4, .value = 0, .index = 0}); }
  bool abort() { return host.write({.type = 0x21, .request = 6, .value = 0, .index = 0}); }
  /// `dfu-util --detach`.
  bool detach() { return host.write({.type = 0x21, .request = 0, .value = 1000, .index = 0}); }

  /// Lets time pass while the bootloader runs.
  void wait(std::chrono::milliseconds time) {
    constexpr std::uint64_t kCyclesPerMillisecond = chip::ClockTree::kUpdateHclkHz / 1'000;
    const std::uint64_t end =
        probe_.model().now() + (static_cast<std::uint64_t>(time.count()) * kCyclesPerMillisecond);
    while (probe_.model().now() < end) {
      constexpr std::uint32_t kStep = 10'000;
      probe_.model().spin(kStep);
      bootloader_.poll();
    }
  }

  /// `dfu-util --download`: returns the state and status that it ends with.
  Status download(std::span<const std::uint8_t> image) {
    REQUIRE(status().state == kIdle);
    std::uint16_t block = 0;
    while (!image.empty()) {
      const auto data = image.first(std::min<std::size_t>(Descriptors::kBlockSize, image.size()));
      REQUIRE(send(block++, data));
      Status now = status();
      while (now.state != kDownloadIdle && now.state != kError) {
        wait(std::chrono::milliseconds{now.wait_ms});
        now = status();
      }
      if (now.state == kError) {
        return now;
      }
      image = image.subspan(data.size());
    }
    REQUIRE(send(block, {}));
    Status now = status();
    while (now.state == kManifestSync || now.state == kManifest) {
      wait(std::chrono::milliseconds{now.wait_ms} + 1s);
      now = status();
    }
    return now;
  }

 private:
  BootingProbe& probe_;
  Bootloader bootloader_;

 public:
  DfuHost host;
};

}  // namespace

TEST_CASE("a new probe takes an application from dfu-util and restarts into it") {
  BootingProbe probe;
  REQUIRE(probe.reset_and_start(ResetKind::PowerOn) == StayReason::Missing);
  const auto image = SampleImage::make(57'228);
  {
    Update update{probe, StayReason::Missing};
    const auto end = update.download(image);
    CHECK(end.state == kIdle);
    CHECK(end.status == kOk);
    CHECK_THROWS_AS(update.wait(3s), ChipReset);
  }
  CHECK_FALSE(probe.reset_and_start(ResetKind::Software).has_value());
  CHECK(probe.application(image.size()) == image);
  CHECK(probe.model().longest_unfed() == 0);
}

TEST_CASE("the application hands over to the bootloader for an update and gets replaced") {
  BootingProbe probe;
  probe.flash().load(boot::Image::kStart, SampleImage::make(20'000));
  REQUIRE_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
  CHECK_THROWS_AS(chip::Handoff::enter_bootloader(), ChipReset);
  REQUIRE(probe.reset_and_start(ResetKind::Software) == StayReason::Requested);
  const auto image = SampleImage::make(30'000, 2);
  {
    Update update{probe, StayReason::Requested};
    CHECK(update.download(image).state == kIdle);
    CHECK_THROWS_AS(update.wait(3s), ChipReset);
  }
  CHECK_FALSE(probe.reset_and_start(ResetKind::Software).has_value());
  CHECK(probe.application(image.size()) == image);
}

TEST_CASE("the bootloader waits as long as it takes") {
  BootingProbe probe;
  probe.reset(ResetKind::PowerOn);
  Update update{probe, StayReason::Missing};
  update.wait(10s);
  // The blue LED.
  CHECK(probe.model().pin_level(2, 12));
  CHECK_FALSE(probe.model().drives_target());
}

TEST_CASE("a wrong file is refused by name, and the right one still goes in") {
  BootingProbe probe;
  probe.reset(ResetKind::PowerOn);
  const std::vector<std::uint8_t> text(5000, 'A');
  const auto image = SampleImage::make(5000);
  Update update{probe, StayReason::Missing};
  const auto end = update.download(text);
  CHECK(end.state == kError);
  CHECK(end.status == kErrorTarget);
  CHECK_FALSE(update.send(1, text));

  REQUIRE(update.clear_status());
  CHECK(update.download(image).state == kIdle);
  CHECK(probe.application(image.size()) == image);
}

TEST_CASE("an end without a beginning is an error, not an update") {
  BootingProbe probe;
  probe.reset(ResetKind::PowerOn);
  Update update{probe, StayReason::Missing};
  REQUIRE(update.send(0, {}));
  static_cast<void>(update.status());
  const auto now = update.status();
  CHECK(now.state == kError);
  CHECK(now.status == kErrorNotDone);
  update.wait(5s);
}

TEST_CASE("a download that was given up is not completed by an empty one") {
  const auto image = SampleImage::make(20'000);
  for (const bool reset_bus : {false, true}) {
    CAPTURE(reset_bus);
    BootingProbe probe;
    probe.reset(ResetKind::PowerOn);
    Update update{probe, StayReason::Missing};
    REQUIRE(update.send(0, std::span{image}.first(2048)));
    static_cast<void>(update.status());
    CHECK(update.status().state == kDownloadIdle);
    if (reset_bus) {
      update.host.reset_bus();
      REQUIRE(update.host.configure());
    } else {
      REQUIRE(update.abort());
    }
    CHECK(update.download({}).status == kErrorNotDone);
    update.wait(5s);
  }
}

TEST_CASE("a file that has lost its end is refused, and the whole one still goes in") {
  BootingProbe probe;
  probe.reset(ResetKind::PowerOn);
  const auto image = SampleImage::make(20'000);
  Update update{probe, StayReason::Missing};
  const auto end = update.download(std::span{image}.first(300));
  CHECK(end.state == kError);
  CHECK(end.status == kErrorNotDone);
  update.wait(5s);

  REQUIRE(update.clear_status());
  CHECK(update.download(image).state == kIdle);
  CHECK(probe.application(image.size()) == image);
}

TEST_CASE("the host can send the probe back to its application") {
  BootingProbe probe;
  probe.flash().load(boot::Image::kStart, SampleImage::make(20'000));
  REQUIRE_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
  CHECK_THROWS_AS(chip::Handoff::enter_bootloader(), ChipReset);
  REQUIRE(probe.reset_and_start(ResetKind::Software) == StayReason::Requested);
  {
    Update update{probe, StayReason::Requested};
    CHECK(update.download(std::vector<std::uint8_t>(5000, 'A')).status == kErrorTarget);
    CHECK_THROWS_AS(static_cast<void>(update.detach()), ChipReset);
  }
  CHECK_FALSE(probe.reset_and_start(ResetKind::Software).has_value());
}

TEST_CASE("an application that has write-protected itself can still be replaced") {
  BootingProbe probe;
  probe.flash().load(boot::Image::kStart, SampleImage::make(20'000));
  for (const std::size_t option : {5U, 6U, 7U}) {
    probe.flash().set_option(option, 0);
  }
  REQUIRE_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
  CHECK_THROWS_AS(chip::Handoff::enter_bootloader(), ChipReset);
  REQUIRE(probe.reset_and_start(ResetKind::Software) == StayReason::Requested);
  // The chip has to be reset before it lets go of the sectors.
  CHECK_THROWS_AS((Update{probe, StayReason::Requested}), ChipReset);
  REQUIRE(probe.reset_and_start(ResetKind::Software) == StayReason::Requested);

  const auto image = SampleImage::make(30'000, 2);
  {
    Update update{probe, StayReason::Requested};
    CHECK(update.download(image).state == kIdle);
    CHECK_THROWS_AS(update.wait(3s), ChipReset);
  }
  CHECK_FALSE(probe.reset_and_start(ResetKind::Software).has_value());
  CHECK(probe.application(image.size()) == image);
}

TEST_CASE("the bootloader does not keep restarting if it cannot take the protection off") {
  BootingProbe probe;
  probe.flash().set_option(0, 0);
  probe.flash().set_option(5, 0);
  probe.reset(ResetKind::PowerOn);
  // The chip would erase itself if the bootloader wrote this back while it is read-protected.
  probe.flash().set_option(0, 0xA5);
  Update update{probe, StayReason::Missing};
  CHECK(update.download(SampleImage::make(5000)).status == kErrorErase);
}

TEST_CASE("the power may fail while the bootloader protects itself, and it does so again later") {
  // Erasing the option bytes, and programming each of the eight.
  constexpr unsigned kOperations = 9;
  const auto first = SampleImage::make(3000);
  const auto second = SampleImage::make(5000, 2);
  const unsigned complete = [&first] {
    BootingProbe probe;
    BootingProbe::prepare_flash();
    boot::Updater updater;
    REQUIRE(updater.write(0, first).has_value());
    REQUIRE(updater.finish().has_value());
    return probe.flash().operations();
  }();

  for (unsigned operation = 0; operation < kOperations; ++operation) {
    CAPTURE(operation);
    BootingProbe probe;
    BootingProbe::prepare_flash();
    probe.flash().cut_power_after(complete - kOperations + operation,
                                  simulator::FlashModel::Cut::EndDone);
    boot::Updater updater;
    REQUIRE(updater.write(0, first).has_value());
    CHECK_THROWS_AS(static_cast<void>(updater.finish().has_value()), simulator::PowerCut);
    CHECK_FALSE(probe.flash().options_match());

    // The new application was already complete.
    REQUIRE_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
    CHECK_THROWS_AS(chip::Handoff::enter_bootloader(), ChipReset);
    REQUIRE(probe.reset_and_start(ResetKind::Software) == StayReason::Requested);
    {
      Update update{probe, StayReason::Requested};
      CHECK(update.download(second).state == kIdle);
      CHECK_THROWS_AS(update.wait(3s), ChipReset);
    }
    CHECK_FALSE(probe.reset_and_start(ResetKind::Software).has_value());
    CHECK(probe.application(second.size()) == second);
    CHECK(probe.flash().options_match());
    CHECK(chip::WriteProtection::covers_bootloader());
    // Only if the power failed before the first byte was back does the chip stay read-protected.
    CHECK((probe.flash().option(0) == 0xA5) == (operation > 1));
  }
}

TEST_CASE("a cable pulled during an update leaves the bootloader ready for the next") {
  BootingProbe probe;
  probe.reset(ResetKind::PowerOn);
  const auto image = SampleImage::make(9000);
  Update update{probe, StayReason::Missing};
  REQUIRE(update.send(0, std::span{image}.first(2048)));
  static_cast<void>(update.status());
  update.host.reset_bus();
  REQUIRE(update.host.configure());
  CHECK(update.download(image).state == kIdle);
  CHECK(probe.application(image.size()) == image);
}

TEST_CASE("the descriptors say what the bootloader is, and why it runs") {
  BootingProbe probe;
  probe.reset(ResetKind::PowerOn);
  Update update{probe, StayReason::Failing};
  DfuHost& host = update.host;

  const auto device = host.descriptor(1).value();
  REQUIRE(device.size() == 18);
  ByteReader ids{std::span{device}.subspan(8)};
  CHECK(ids.u16() == 0x1209);
  CHECK(ids.u16() == 0x0002);
  CHECK(host.string(device[14]) == "dseg");
  CHECK(host.string(device[15]) == "probe-hs bootloader");
  CHECK(host.string(device[16]).size() == 24);
  CHECK(host.descriptor(6).value().size() == 10);

  const auto configuration = host.descriptor(2).value();
  REQUIRE(configuration.size() == 27);
  CHECK(ByteReader{std::span{configuration}.subspan(2)}.u16() == 27);
  const auto interface = std::span{configuration}.subspan(9, 9);
  CHECK(interface[4] == 0);
  CHECK(interface[5] == 0xFE);
  CHECK(interface[6] == 0x01);
  CHECK(interface[7] == 0x02);
  CHECK(host.string(interface[8]) == "Application (keeps failing)");
  const auto dfu = std::span{configuration}.subspan(18);
  CHECK(dfu[1] == 0x21);
  CHECK(ByteReader{dfu.subspan(5)}.u16() == Descriptors::kBlockSize);
}

TEST_CASE("the bootloader has one configuration, which is the same at either speed") {
  BootingProbe probe;
  probe.reset(ResetKind::PowerOn);
  Update update{probe, StayReason::Requested};
  DfuHost& host = update.host;
  constexpr std::uint8_t kConfiguration = 2;
  constexpr std::uint8_t kOtherSpeedConfiguration = 7;
  auto expected = host.descriptor(kConfiguration).value();
  expected[1] = kOtherSpeedConfiguration;
  CHECK(host.descriptor(kOtherSpeedConfiguration) == expected);
  probe.model().expect_library_refusal();
  CHECK_FALSE(host.descriptor(kConfiguration, 1).has_value());
  CHECK_FALSE(host.descriptor(kOtherSpeedConfiguration, 1).has_value());
}

TEST_CASE("Windows finds the descriptors that bind WinUSB") {
  BootingProbe probe;
  probe.reset(ResetKind::PowerOn);
  Update update{probe, StayReason::Missing};
  const auto store = update.host.descriptor(15).value();
  REQUIRE(store.size() == 33);
  ByteReader capability{std::span{store}.subspan(5 + 20 + 4)};
  const std::uint16_t length = capability.u16();
  const std::uint8_t request = capability.u8();

  const auto set =
      update.host.read({.type = 0xC0, .request = request, .value = 0, .index = 7}, length).value();
  REQUIRE(set.size() == length);
  CHECK(ByteReader{std::span{set}.subspan(8)}.u16() == length);
  // The features directly follow the header: no configuration or function in between.
  CHECK(ByteReader{std::span{set}.subspan(12)}.u16() == 3);
  CHECK(std::string{set.begin() + 14, set.begin() + 20} == "WINUSB");
  CHECK(ByteReader{std::span{set}.subspan(32)}.u16() == 4);
  CHECK_FALSE(
      update.host.read({.type = 0xC0, .request = request, .value = 0, .index = 4}, 16).has_value());
}
