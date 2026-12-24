#include "simulator/flash_model.hpp"

#include <algorithm>
#include <bit>
#include <format>
#include <limits>

#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

// Registers.
constexpr std::uint32_t kKey = 0x04;
constexpr std::uint32_t kOptionKey = 0x08;
constexpr std::uint32_t kStatus = 0x0C;
constexpr std::uint32_t kControl = 0x10;
constexpr std::uint32_t kAddress = 0x14;
constexpr std::uint32_t kLoadedOptions = 0x1C;
constexpr std::uint32_t kLoadedProtection = 0x20;
constexpr std::uint32_t kPageModeKey = 0x24;

constexpr std::uint32_t kFirstKey = 0x4567'0123;
constexpr std::uint32_t kSecondKey = 0xCDEF'89AB;

// Bits of the control register.
constexpr std::uint32_t kEraseSector = 1U << 1;
constexpr std::uint32_t kProgramOptions = 1U << 4;
constexpr std::uint32_t kEraseOptions = 1U << 5;
constexpr std::uint32_t kStart = 1U << 6;
constexpr std::uint32_t kLocked = 1U << 7;
constexpr std::uint32_t kOptionsUnlocked = 1U << 9;
constexpr std::uint32_t kPageModeLocked = 1U << 15;
constexpr std::uint32_t kProgramPage = 1U << 16;
constexpr std::uint32_t kErasePage = 1U << 17;
constexpr std::uint32_t kStartPage = 1U << 21;
constexpr std::uint32_t kModes =
    kEraseSector | kProgramOptions | kEraseOptions | kProgramPage | kErasePage;

// Bits of the status register.
constexpr std::uint32_t kBusy = 1U << 0;
constexpr std::uint32_t kWordBusy = 1U << 1;
constexpr std::uint32_t kProtectionError = 1U << 4;
constexpr std::uint32_t kDone = 1U << 5;

constexpr std::uint32_t kControllerView = 0x0800'0000;
constexpr std::uint32_t kSectorBytes = 4096;
constexpr std::uint32_t kPageBytes = 256;

/// Of the bootloader's clock, on which flash is written.
constexpr std::uint64_t kCyclesPerMillisecond = 96'000;

class OptionByte {
 public:
  static constexpr std::uint16_t encode(std::uint8_t value) {
    return static_cast<std::uint16_t>(value | ((value ^ 0xFFU) << 8));
  }
  static constexpr bool matches(std::uint16_t stored) {
    return ((stored >> 8) ^ (stored & 0xFFU)) == 0xFF;
  }
  /// What the chip takes it for.
  static constexpr std::uint8_t decode(std::uint16_t stored) {
    return matches(stored) ? static_cast<std::uint8_t>(stored) : std::uint8_t{0xFF};
  }
};

constexpr std::uint8_t kReadable = 0xA5;
constexpr std::uint16_t kErasedHalf = 0xE339;

}  // namespace

FlashModel::FlashModel() : memory_(kSize / 4, kErased) {
  options_.fill(OptionByte::encode(0xFF));
  options_[0] = OptionByte::encode(kReadable);
  reset();
}

void FlashModel::reset() {
  const bool match = options_match();
  const bool readable = options_[0] == OptionByte::encode(kReadable);
  loaded_options_ = (match ? 0U : 1U) | (readable ? 0U : 2U) |
                    (std::uint32_t{OptionByte::decode(options_[1])} << 2);
  loaded_protection_ = 0;
  for (unsigned index = 0; index < 4; ++index) {
    loaded_protection_ |= std::uint32_t{OptionByte::decode(options_.at(4 + index))} << (8 * index);
  }
  control_ = kLocked | kPageModeLocked;
  status_ = 0;
  half_open_.reset();
  page_.reset();
  loaded_words_.clear();
  busy_until_ = 0;
  word_busy_until_ = 0;
  operations_left_.reset();
}

std::uint32_t FlashModel::read(std::uint32_t offset) const { return memory_.at(offset / 4); }

std::uint32_t FlashModel::read_option(std::uint32_t offset) const {
  const std::size_t index = offset / 2;
  return options_.at(index) | (std::uint32_t{options_.at(index + 1)} << 16);
}

std::uint32_t FlashModel::read_register(std::uint32_t offset, std::uint64_t now) const {
  switch (offset) {
    case kStatus:
      return (busy(now) ? (status_ & ~kDone) | kBusy : status_) |
             (now < word_busy_until_ ? kWordBusy : 0U);
    case kControl:
      return control_;
    case kLoadedOptions:
      return loaded_options_;
    case kLoadedProtection:
      return loaded_protection_;
    default:
      throw Failure{std::format("read of flash controller register {:#x}", offset)};
  }
}

void FlashModel::write_register(std::uint32_t offset, std::uint32_t value, std::uint64_t now) {
  if (busy(now)) {
    throw Failure{"a flash controller register was written while it was busy"};
  }
  switch (offset) {
    case kKey:
    case kPageModeKey:
    case kOptionKey: {
      if (offset != kKey && (control_ & kLocked) != 0) {
        throw Failure{"the flash controller's inner locks were tried before the outer one"};
      }
      if (value != (half_open_ == offset ? kSecondKey : kFirstKey)) {
        throw Failure{"the flash controller got a wrong key"};
      }
      if (!half_open_) {
        half_open_ = offset;
        return;
      }
      half_open_.reset();
      if (offset == kOptionKey) {
        control_ |= kOptionsUnlocked;
      } else {
        control_ &= ~(offset == kKey ? kLocked : kPageModeLocked);
      }
      return;
    }
    case kStatus:
      status_ &= ~(value & (kProtectionError | kDone));
      return;
    case kAddress:
      address_ = value;
      return;
    case kControl:
      break;
    default:
      throw Failure{std::format("write to flash controller register {:#x}", offset)};
  }

  if ((control_ & kLocked) != 0) {
    throw Failure{"the flash controller was used while locked"};
  }
  if (std::popcount(value & kModes) > 1) {
    throw Failure{"the flash controller was asked for two things at once"};
  }
  // The locks can be closed here but not opened, and the option bytes' the same.
  const std::uint32_t closed = (control_ | value) & (kLocked | kPageModeLocked);
  const std::uint32_t options = control_ & value & kOptionsUnlocked;
  control_ = (value & kModes) | closed | options;
  if ((control_ & kProgramPage) == 0) {
    page_.reset();
    loaded_words_.clear();
  }
  if ((value & kStart) != 0) {
    start_erasure(now);
  }
  if ((value & kStartPage) != 0) {
    start_programming(now);
  }
}

void FlashModel::write(std::uint32_t offset, std::uint32_t value, std::uint64_t now) {
  if ((control_ & kProgramPage) == 0 || (control_ & kPageModeLocked) != 0) {
    throw Failure{"flash was written outside page programming"};
  }
  if (busy(now) || now < word_busy_until_) {
    throw Failure{"flash was written before it had taken the word before"};
  }
  const std::uint32_t page = offset / kPageBytes;
  if (page_.value_or(page) != page) {
    throw Failure{"one programming spread over two pages of flash"};
  }
  page_ = page;
  const std::uint32_t index = (offset % kPageBytes) / 4;
  loaded_words_.insert(index);
  page_buffer_.at(index) = value;
  constexpr std::uint64_t kWordCycles = 20;
  word_busy_until_ = now + kWordCycles;
}

void FlashModel::start_erasure(std::uint64_t now) {
  constexpr std::uint64_t kMilliseconds = 16;
  // The datasheet has no time for the option bytes, so the firmware has to cope with a long one.
  constexpr std::uint64_t kOptionMilliseconds = 200;
  if ((control_ & kEraseOptions) != 0) {
    if ((control_ & kOptionsUnlocked) == 0) {
      throw Failure{"the option bytes were erased while locked"};
    }
    // Erased bytes do not match their complements.
    options_.fill(kErasedHalf);
    if (!powered()) {
      throw PowerCut{};
    }
    begin(now, kOptionMilliseconds);
    return;
  }
  const bool sector = (control_ & kEraseSector) != 0;
  if (!sector && ((control_ & kErasePage) == 0 || (control_ & kPageModeLocked) != 0)) {
    throw Failure{"the flash controller was started with nothing to do"};
  }
  const std::uint32_t bytes = sector ? kSectorBytes : kPageBytes;
  if (address_ < kControllerView || address_ >= kControllerView + kSize || address_ % bytes != 0) {
    throw Failure{std::format("an erasure of {:#010x}", address_)};
  }
  const std::uint32_t offset = address_ - kControllerView;
  if (!writable(offset)) {
    status_ |= kProtectionError;
    return;
  }
  const bool whole = powered();
  std::ranges::fill(reached(std::span{memory_}.subspan(offset / 4, bytes / 4), whole), kErased);
  if (!whole) {
    throw PowerCut{};
  }
  begin(now, kMilliseconds);
}

void FlashModel::start_programming(std::uint64_t now) {
  if (!page_ || loaded_words_.size() != kPageWords) {
    throw Failure{"a page of flash was programmed before all of it was loaded"};
  }
  const std::uint32_t offset = *page_ * kPageBytes;
  if (!writable(offset)) {
    status_ |= kProtectionError;
    return;
  }
  const auto page = std::span{memory_}.subspan(offset / 4, kPageWords);
  if (std::ranges::any_of(page, [](std::uint32_t word) { return word != kErased; })) {
    throw Failure{"a page of flash was programmed without being erased first"};
  }
  const bool whole = powered();
  std::ranges::copy(reached(std::span<std::uint32_t>{page_buffer_}, whole),
                    reached(page, whole).begin());
  page_.reset();
  loaded_words_.clear();
  if (!whole) {
    throw PowerCut{};
  }
  constexpr std::uint64_t kMilliseconds = 2;
  begin(now, kMilliseconds);
}

void FlashModel::write_option(std::uint32_t offset, std::uint16_t value, std::uint64_t now) {
  if ((control_ & kProgramOptions) == 0 || (control_ & kOptionsUnlocked) == 0) {
    throw Failure{"an option byte was written while locked"};
  }
  if (busy(now)) {
    throw Failure{"an option byte was written before the one before it was done"};
  }
  std::uint16_t& option = options_.at(offset / 2);
  if (option != kErasedHalf) {
    throw Failure{"an option byte was programmed without being erased first"};
  }
  if (!powered()) {
    throw PowerCut{};
  }
  if (offset == 0 && static_cast<std::uint8_t>(value) == kReadable && (loaded_options_ & 2U) != 0) {
    std::ranges::fill(memory_, kErased);
  }
  // The controller works out the complement by itself.
  option = OptionByte::encode(static_cast<std::uint8_t>(value));
  begin(now, 1);
}

bool FlashModel::powered() {
  ++operations_;
  if (!operations_left_) {
    return true;
  }
  return (*operations_left_)-- > 0;
}

void FlashModel::begin(std::uint64_t now, std::uint64_t milliseconds) {
  busy_until_ = broken_ ? std::numeric_limits<std::uint64_t>::max()
                        : now + (milliseconds * kCyclesPerMillisecond);
  status_ |= kDone;
}

bool FlashModel::writable(std::uint32_t offset) const {
  // A read-protected chip keeps its first sector whatever the option bytes say.
  if (offset < kSectorBytes && (loaded_options_ & 2U) != 0) {
    return false;
  }
  return ((loaded_protection_ >> (offset / kSectorBytes)) & 1) != 0;
}

void FlashModel::load(std::uint32_t address, std::span<const std::uint8_t> image) {
  // A programmer erases the pages that it writes, and fills the last one up.
  for (std::size_t start = 0; start < image.size(); start += kPageBytes) {
    const auto rest = image.subspan(start);
    for (std::uint32_t byte = 0; byte < kPageBytes; ++byte) {
      const std::uint32_t value = byte < rest.size() ? rest[byte] : 0xFF;
      std::uint32_t& word = memory_.at((address + start + byte) / 4);
      const unsigned shift = 8 * (byte % 4);
      word = (word & ~(0xFFU << shift)) | (value << shift);
    }
  }
}

void FlashModel::set_option(std::size_t index, std::uint8_t value) {
  options_.at(index) = OptionByte::encode(value);
}

std::uint8_t FlashModel::option(std::size_t index) const {
  return OptionByte::decode(options_.at(index));
}

bool FlashModel::options_match() const {
  return std::ranges::all_of(options_, OptionByte::matches);
}

}  // namespace dseg::simulator
