#include "boot/updater.hpp"

#include <algorithm>

#include "chip/watchdog.hpp"
#include "chip/write_protection.hpp"

namespace dseg::boot {

using chip::Flash;
using chip::FlashPage;
using chip::FlashSector;

Updater::Result Updater::write(std::uint16_t block, std::span<const std::uint8_t> data) {
  finished_ = false;
  if (block == 0) {
    filled_ = 0;
    stored_ = 0;
    receiving_ = true;
  } else if (!receiving_ || block != next_block_) {
    receiving_ = false;
    return std::unexpected{UpdateError::OutOfOrder};
  }
  next_block_ = static_cast<std::uint16_t>(block + 1);
  const Result result = take(data);
  receiving_ = result.has_value();
  return result;
}

Updater::Result Updater::finish() {
  if (!receiving_ || stored_ + filled_ == 0) {
    return std::unexpected{UpdateError::NotStarted};
  }
  receiving_ = false;
  std::ranges::fill(std::span{page_}.subspan(filled_), std::uint8_t{0xFF});
  if (const Result result = check(); !result) {
    return result;
  }
  if (stored_ + filled_ < length_) {
    return std::unexpected{UpdateError::Incomplete};
  }
  if (filled_ > 0) {
    if (const Result result = store_page(); !result) {
      return result;
    }
  }
  constexpr FlashPage kFirst = FlashPage::containing<Image::kStart>();
  if (!Image::describe(first_page_, stored_) || !Flash::program(kFirst, first_page_)) {
    return std::unexpected{UpdateError::Program};
  }
  // This bootloader has just shown that it can replace the application, so it is safe to make it
  // permanent. The new application is no worse off if that does not work, and the next update
  // tries again.
  if (!chip::WriteProtection::covers_bootloader()) {
    static_cast<void>(chip::WriteProtection::cover_bootloader().has_value());
  }
  finished_ = true;
  return {};
}

Updater::Result Updater::take(std::span<const std::uint8_t> data) {
  while (!data.empty()) {
    const auto room = std::span{page_}.subspan(filled_);
    const auto part = data.first(std::min(room.size(), data.size()));
    std::ranges::copy(part, room.begin());
    filled_ += part.size();
    data = data.subspan(part.size());
    if (filled_ == page_.size()) {
      if (const Result result = check().and_then([this] { return store_page(); }); !result) {
        return result;
      }
    }
  }
  return {};
}

Updater::Result Updater::check() {
  if (stored_ == 0) {
    const auto length = Image::stated_length(page_);
    if (!length) {
      return std::unexpected{UpdateError::WrongImage};
    }
    length_ = *length;
  }
  if (length_ > Image::kLargest || stored_ + filled_ > length_) {
    return std::unexpected{UpdateError::TooLong};
  }
  return {};
}

Updater::Result Updater::store_page() {
  const std::uint32_t address = Image::kStart + stored_;
  if (stored_ == 0) {
    if (!Image::discard()) {
      return std::unexpected{UpdateError::Erase};
    }
    first_page_ = page_;
  } else {
    if (const auto sector = FlashSector::at(address); sector && !Flash::erase(*sector)) {
      return std::unexpected{UpdateError::Erase};
    }
    const auto page = FlashPage::at(address);
    if (!page || !Flash::program(*page, page_)) {
      return std::unexpected{UpdateError::Program};
    }
  }
  chip::Watchdog::feed();
  stored_ += FlashPage::kSize;
  filled_ = 0;
  return {};
}

}  // namespace dseg::boot
