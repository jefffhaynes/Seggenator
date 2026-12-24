#include "chip/write_protection.hpp"

#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <span>

#include "chip/flash_controller.hpp"
#include "chip/register.hpp"
#include "chip/watchdog.hpp"
#include "platform.hpp"

namespace dseg::chip {
namespace {

struct LoadedOptions {
  std::uint32_t mismatch : 1;
  std::uint32_t read_protected : 1;
  std::uint32_t user : 8;
  std::uint32_t reserved_10 : 22;
};

constexpr Register<LoadedOptions> kLoadedOptions{0x4002'201C};

/// The eight option bytes. Flash holds each in a half-word, under its complement.
class OptionBytes {
 public:
  /// Reads them. One that does not match its complement gets its value from the factory, which
  /// is also what the chip takes it for.
  OptionBytes() {
    for (std::size_t index = 0; index < kCount; ++index) {
      values_[index] = decoded(half_word(index));
    }
    if (!read_protected()) {
      values_[kReadProtection] = kReadable;
    }
  }

  void protect_bootloader() { values_[kBootloader] = kProtected; }

  [[nodiscard]] bool blocks_application() const {
    return std::ranges::any_of(std::span{values_}.subspan<kApplication>(),
                               [](std::uint8_t sectors) { return sectors != kWritable; });
  }
  void unprotect_application() {
    std::ranges::fill(std::span{values_}.subspan<kApplication>(), kWritable);
  }

  /// Whether flash holds exactly these.
  [[nodiscard]] bool stored() const {
    for (std::size_t index = 0; index < kCount; ++index) {
      if (half_word(index) != encoded(values_[index])) {
        return false;
      }
    }
    return true;
  }

  /// Replaces what flash holds.
  [[nodiscard]] Flash::Result store() const {
    // A read-protected chip can change its options and stay read-protected. But it erases all of
    // its flash, this program included, when it is told to become readable.
    if (read_protected() && values_[kReadProtection] == kReadable) {
      return std::unexpected{FlashError::Protected};
    }
    {
      FlashController controller;
      if (!controller.unlocked() || !controller.unlock_options()) {
        return std::unexpected{FlashError::Locked};
      }
      if (const auto result = write(controller); !result) {
        return result;
      }
    }
    if (!stored()) {
      return std::unexpected{FlashError::Verify};
    }
    return {};
  }

 private:
  static constexpr std::size_t kCount = 8;
  static constexpr std::size_t kReadProtection = 0;
  /// Sectors 0 to 7, with a bit for each that is clear where it is protected. The bytes after it
  /// are for the others: the application's, and with the last bit all that the chip has beyond.
  static constexpr std::size_t kBootloader = 4;
  static_assert(Handoff::kApplicationStart == 8 * FlashSector::kSize,
                "the bootloader's sectors have to fill one option byte");
  static constexpr std::size_t kApplication = kBootloader + 1;

  static constexpr std::uint8_t kReadable = 0xA5;
  static constexpr std::uint8_t kProtected = 0x00;
  static constexpr std::uint8_t kWritable = 0xFF;
  static constexpr std::uint8_t kFactory = 0xFF;

  [[nodiscard]] static bool read_protected() { return kLoadedOptions.read().read_protected == 1; }

  [[nodiscard]] static constexpr std::uint32_t address(std::size_t index) {
    return 0x1FFF'F800 + (2 * static_cast<std::uint32_t>(index));
  }
  [[nodiscard]] static std::uint16_t half_word(std::size_t index) {
    const std::uint32_t pair = RawRegister{address(index - (index % 2))}.read();
    return static_cast<std::uint16_t>(index % 2 == 0 ? pair : pair >> 16);
  }
  [[nodiscard]] static constexpr std::uint8_t decoded(std::uint16_t half_word) {
    const auto value = static_cast<std::uint8_t>(half_word);
    return encoded(value) == half_word ? value : kFactory;
  }
  [[nodiscard]] static constexpr std::uint16_t encoded(std::uint8_t value) {
    return static_cast<std::uint16_t>(value | ((value ^ 0xFFU) << 8));
  }

  /// Expects the option bytes to be unlocked.
  [[nodiscard]] Flash::Result write(FlashController& controller) const {
    using Control = FlashController::Control;
    Watchdog::feed();
    controller.change([](Control& control) { control.erase_options = 1; });
    controller.change([](Control& control) { control.start = 1; });
    Flash::Result result = controller.finish();
    controller.change([](Control& control) { control.erase_options = 0; });
    Watchdog::feed();

    // In order, because the byte that keeps the chip readable comes first.
    controller.change([](Control& control) { control.program_options = 1; });
    for (std::size_t index = 0; index < kCount && result; ++index) {
      platform::Bus::write_half(address(index), encoded(values_[index]));
      result = controller.finish();
    }
    controller.change([](Control& control) { control.program_options = 0; });
    return result;
  }

  std::array<std::uint8_t, kCount> values_{};
};

}  // namespace

bool WriteProtection::covers_bootloader() {
  OptionBytes options;
  options.protect_bootloader();
  options.unprotect_application();
  return options.stored();
}

Flash::Result WriteProtection::cover_bootloader() {
  OptionBytes options;
  options.protect_bootloader();
  options.unprotect_application();
  return options.store();
}

bool WriteProtection::blocks_application() { return OptionBytes{}.blocks_application(); }

Flash::Result WriteProtection::unblock_application() {
  OptionBytes options;
  options.unprotect_application();
  return options.store();
}

}  // namespace dseg::chip
