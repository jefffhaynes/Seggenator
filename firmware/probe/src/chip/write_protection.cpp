#include "chip/write_protection.hpp"

#include <array>
#include <cstddef>
#include <cstdint>
#include <ranges>

#include "chip/flash_controller.hpp"
#include "chip/register.hpp"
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
/// One bit per sector, clear where it is protected.
constexpr RawRegister kLoadedProtection{0x4002'2020};

constexpr std::uint32_t kBootloaderSectors = Handoff::kApplicationStart / FlashSector::kSize;
static_assert(kBootloaderSectors == 8, "the bootloader's sectors have to fill one option byte");
constexpr std::uint32_t kBootloaderMask = 0xFF;

/// The eight option bytes as flash holds them: each in a half-word, under its complement.
class OptionBytes {
 public:
  /// Reads them. One that does not match its complement gets its value from the factory, which
  /// is also what the chip takes it for.
  OptionBytes() {
    for (std::size_t index = 0; index < kCount; index += 2) {
      const std::uint32_t pair = RawRegister{address(index)}.read();
      values_[index] = value(pair & 0xFFFF);
      values_[index + 1] = value(pair >> 16);
    }
  }

  void protect_bootloader() {
    values_[kReadProtection] = kReadable;
    values_[kFirstSectors] = 0;
  }

  /// Expects the option bytes to be unlocked.
  [[nodiscard]] Flash::Result store(FlashController& controller) const {
    using Control = FlashController::Control;
    controller.change([](Control& control) { control.erase_options = 1; });
    controller.change([](Control& control) { control.start = 1; });
    Flash::Result result = controller.finish();
    controller.change([](Control& control) { control.erase_options = 0; });

    // In order, because the byte that keeps the chip readable comes first.
    controller.change([](Control& control) { control.program_options = 1; });
    for (std::size_t index = 0; index < kCount && result; ++index) {
      platform::Bus::write_half(address(index), stored(values_[index]));
      result = controller.finish();
    }
    controller.change([](Control& control) { control.program_options = 0; });
    return result;
  }

  bool operator==(const OptionBytes&) const = default;

 private:
  static constexpr std::size_t kCount = 8;
  static constexpr std::size_t kReadProtection = 0;
  static constexpr std::size_t kFirstSectors = 4;
  static constexpr std::uint8_t kReadable = 0xA5;
  static constexpr std::uint8_t kFactory = 0xFF;

  [[nodiscard]] static constexpr std::uint32_t address(std::size_t index) {
    return 0x1FFF'F800 + (2 * static_cast<std::uint32_t>(index));
  }
  [[nodiscard]] static constexpr std::uint8_t value(std::uint32_t stored) {
    const auto low = static_cast<std::uint8_t>(stored);
    return (low ^ (stored >> 8)) == 0xFF ? low : kFactory;
  }
  [[nodiscard]] static constexpr std::uint16_t stored(std::uint8_t value) {
    return static_cast<std::uint16_t>(value | ((value ^ 0xFFU) << 8));
  }

  std::array<std::uint8_t, kCount> values_{};
};

}  // namespace

bool WriteProtection::covers_bootloader() {
  return (kLoadedProtection.read() & kBootloaderMask) == 0;
}

Flash::Result WriteProtection::cover_bootloader() {
  // Making a read-protected chip readable erases all of its flash, and there is no other value
  // that this could write.
  if (kLoadedOptions.read().read_protected == 1) {
    return std::unexpected{FlashError::Protected};
  }
  OptionBytes options;
  options.protect_bootloader();
  {
    FlashController controller;
    if (!controller.unlocked() || !controller.unlock_options()) {
      return std::unexpected{FlashError::Locked};
    }
    if (const auto result = options.store(controller); !result) {
      return result;
    }
  }
  if (OptionBytes{} != options) {
    return std::unexpected{FlashError::Verify};
  }
  return {};
}

}  // namespace dseg::chip
