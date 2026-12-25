#include "boot/updater.hpp"

#include <algorithm>
#include <cstdint>
#include <span>
#include <vector>

#include "boot/probe.hpp"
#include "chip/handoff.hpp"
#include "chip/write_protection.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using boot::Image;
using boot::StayReason;
using boot::UpdateError;
using boot::Updater;
using simulator::BootingProbe;
using simulator::PowerCut;
using simulator::SampleImage;
using ResetKind = BootingProbe::ResetKind;

namespace {

class Host {
 public:
  /// Sends the whole of `image` in blocks of `block_size`.
  static Updater::Result update(Updater& updater, std::span<const std::uint8_t> image,
                                std::size_t block_size) {
    std::uint16_t block = 0;
    while (!image.empty()) {
      const auto data = image.first(std::min(block_size, image.size()));
      if (const auto result = updater.write(block++, data); !result) {
        return result;
      }
      image = image.subspan(data.size());
    }
    return updater.finish();
  }
};

/// A probe whose bootloader has stayed.
class StayingProbe : public BootingProbe {
 public:
  StayingProbe() { prepare_flash(); }

  Updater updater;
};

}  // namespace

TEST_CASE("an image arrives whole, in blocks of any size") {
  for (const std::size_t block_size : {7U, 64U, 256U, 1000U, 2048U, 4096U}) {
    CAPTURE(block_size);
    StayingProbe probe;
    const auto image = SampleImage::make(10'001);
    REQUIRE(Host::update(probe.updater, image, block_size).has_value());
    CHECK(probe.updater.finished());
    CHECK(probe.application(image.size()) == image);
    CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
  }
}

TEST_CASE("an image may be smaller than a page or fill all of its place") {
  for (const std::size_t size :
       {std::size_t{100}, std::size_t{256}, std::size_t{Image::kLargest}}) {
    CAPTURE(size);
    StayingProbe probe;
    const auto image = SampleImage::make(size);
    REQUIRE(Host::update(probe.updater, image, 2048).has_value());
    CHECK(probe.application(image.size()) == image);
    CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
  }
}

TEST_CASE("a file that is no application or does not fit leaves the old one alone") {
  StayingProbe probe;
  const auto old = SampleImage::make(5000);
  REQUIRE(Host::update(probe.updater, old, 2048).has_value());

  const std::vector<std::uint8_t> text(5000, 'A');
  CHECK(Host::update(probe.updater, text, 2048).error() == UpdateError::WrongImage);
  const auto word = std::span{text}.first(4);
  CHECK(Host::update(probe.updater, word, 2048).error() == UpdateError::WrongImage);
  const auto too_long = SampleImage::make(Image::kLargest + 1);
  CHECK(Host::update(probe.updater, too_long, 2048).error() == UpdateError::TooLong);
  CHECK_FALSE(probe.updater.finished());
  CHECK(probe.updater.finish().error() == UpdateError::NotStarted);

  CHECK(probe.application(old.size()) == old);
  CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
}

TEST_CASE("a file that has lost its end is not taken for an application") {
  const auto old = SampleImage::make(5000);
  const auto image = SampleImage::make(10'001, 2);
  for (const std::size_t size : {16U, 100U, 255U, 256U, 300U, 2048U, 9984U, 10'000U}) {
    CAPTURE(size);
    StayingProbe probe;
    REQUIRE(Host::update(probe.updater, old, 2048).has_value());
    const auto beginning = std::span{image}.first(size);
    CHECK(Host::update(probe.updater, beginning, 2048).error() == UpdateError::Incomplete);
    CHECK_FALSE(probe.updater.finished());
    if (size < chip::FlashPage::kSize) {
      CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
      CHECK(probe.application(old.size()) == old);
    } else {
      CHECK(probe.reset_and_start(ResetKind::PowerOn) == StayReason::Missing);
    }
  }
}

TEST_CASE("a file that goes on after the image's end is not taken for an application") {
  for (const std::size_t size : {100U, 255U, 256U, 10'001U, 10'240U}) {
    for (const std::size_t more : {1U, 3000U}) {
      CAPTURE(size);
      CAPTURE(more);
      StayingProbe probe;
      auto image = SampleImage::make(size);
      image.resize(size + more, 0xFF);
      CHECK(Host::update(probe.updater, image, 2048).error() == UpdateError::TooLong);
      CHECK_FALSE(probe.updater.finished());
      CHECK(probe.reset_and_start(ResetKind::PowerOn) == StayReason::Missing);
    }
  }
}

TEST_CASE("blocks have to follow each other") {
  StayingProbe probe;
  const auto image = SampleImage::make(5000);
  const auto block = std::span{image}.first(1000);
  CHECK(probe.updater.write(1, block).error() == UpdateError::OutOfOrder);
  REQUIRE(probe.updater.write(0, block).has_value());
  REQUIRE(probe.updater.write(1, block).has_value());
  CHECK(probe.updater.write(1, block).error() == UpdateError::OutOfOrder);
  CHECK(probe.updater.write(2, block).error() == UpdateError::OutOfOrder);
  CHECK(probe.updater.finish().error() == UpdateError::NotStarted);

  // Starting over is always possible.
  REQUIRE(Host::update(probe.updater, image, 2048).has_value());
  CHECK(probe.application(image.size()) == image);
}

TEST_CASE("an abandoned update can be followed by another, but not completed") {
  StayingProbe probe;
  const auto abandoned = SampleImage::make(4096);
  REQUIRE(probe.updater.write(0, std::span{abandoned}.first(2048)).has_value());
  REQUIRE(probe.updater.write(1, std::span{abandoned}.last(2048)).has_value());
  probe.updater.abandon();
  CHECK(probe.updater.write(2, {}).error() == UpdateError::OutOfOrder);
  CHECK(probe.updater.finish().error() == UpdateError::NotStarted);

  const auto image = SampleImage::make(3000, 2);
  REQUIRE(Host::update(probe.updater, image, 2048).has_value());
  probe.updater.abandon();
  CHECK(probe.updater.finished());
  CHECK(probe.application(image.size()) == image);
  CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
}

TEST_CASE("there is nothing to finish before the first block") {
  StayingProbe probe;
  CHECK(probe.updater.finish().error() == UpdateError::NotStarted);
}

TEST_CASE("the first update makes the bootloader permanent, and later ones leave that alone") {
  StayingProbe probe;
  const auto image = SampleImage::make(3000);
  CHECK_FALSE(chip::WriteProtection::covers_bootloader());
  REQUIRE(Host::update(probe.updater, image, 2048).has_value());
  const unsigned first = probe.flash().operations();

  probe.reset(ResetKind::Software);
  BootingProbe::prepare_flash();
  CHECK(chip::WriteProtection::covers_bootloader());
  REQUIRE(Host::update(probe.updater, image, 2048).has_value());
  CHECK(probe.flash().operations() - first < first);
  CHECK(probe.flash().options_match());
}

TEST_CASE("the power may fail at any moment, and the probe never starts half an application") {
  const auto old_image = SampleImage::make(9000, 1);
  const auto new_image = SampleImage::make(11'000, 2);
  for (const bool old_has_record : {true, false}) {
    for (const auto cut :
         {simulator::FlashModel::Cut::BeginningDone, simulator::FlashModel::Cut::EndDone}) {
      bool complete = false;
      for (unsigned operations = 0; !complete; ++operations) {
        CAPTURE(old_has_record);
        CAPTURE(cut == simulator::FlashModel::Cut::EndDone);
        CAPTURE(operations);
        StayingProbe probe;
        if (old_has_record) {
          REQUIRE(Host::update(probe.updater, old_image, 2048).has_value());
        } else {
          probe.flash().load(Image::kStart, old_image);
        }
        REQUIRE_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());

        probe.reset(ResetKind::PowerOn);
        BootingProbe::prepare_flash();
        probe.flash().cut_power_after(operations, cut);
        try {
          complete = Host::update(probe.updater, new_image, 2048).has_value();
        } catch (const PowerCut&) {
          complete = false;
        }

        if (!probe.reset_and_start(ResetKind::PowerOn)) {
          const bool is_old = probe.application(old_image.size()) == old_image;
          const bool is_new = probe.application(new_image.size()) == new_image;
          CHECK((is_old || is_new));
        }
        // Whatever happened, the next update works.
        probe.reset(ResetKind::PowerOn);
        BootingProbe::prepare_flash();
        REQUIRE(Host::update(probe.updater, new_image, 2048).has_value());
        CHECK_FALSE(probe.reset_and_start(ResetKind::PowerOn).has_value());
        CHECK(probe.application(new_image.size()) == new_image);
        REQUIRE(operations < 200);
      }
    }
  }
}
