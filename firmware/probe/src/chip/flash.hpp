/// Erasing and programming the flash that holds the application.
///
/// The controller erases sectors of 4 KiB and programs pages of 256 bytes. It works from the
/// core's clock, which has to be `ClockTree::Speed::Update` for it, with `UpdateClock` running.

#pragma once

#include <array>
#include <chrono>
#include <cstddef>
#include <cstdint>
#include <expected>
#include <optional>
#include <span>

#include "chip/handoff.hpp"

namespace dseg::chip {

enum class FlashError : std::uint8_t {
  Locked,     ///< The controller cannot be unlocked. Only a reset makes it listen again.
  Protected,  ///< The option bytes forbid the change.
  Timeout,
  Verify,  ///< Reading back gave something else.
};

/// A stretch of `kBytes` that may be erased and programmed. There is no such object for any part
/// of the bootloader, so nothing can ask the driver to overwrite it.
template <std::uint32_t kBytes>
class FlashBlock {
 public:
  static constexpr std::uint32_t kSize = kBytes;

  /// The block that starts at `address`, or nothing if none does.
  [[nodiscard]] static constexpr std::optional<FlashBlock> at(std::uint32_t address) {
    if (address % kSize != 0 || address < Handoff::kApplicationStart ||
        address >= Handoff::kFlashEnd) {
      return std::nullopt;
    }
    return FlashBlock{address};
  }

  /// The block that `address` is in, or nothing outside the application's part of the flash.
  [[nodiscard]] static constexpr std::optional<FlashBlock> around(std::uint32_t address) {
    return at(address - (address % kSize));
  }

  /// The block that the constant `kAddress` is in. Outside the application's part of the flash
  /// this does not compile.
  template <std::uint32_t kAddress>
  [[nodiscard]] static consteval FlashBlock containing() {
    static_assert(around(kAddress).has_value());
    return FlashBlock{kAddress - (kAddress % kSize)};
  }

  [[nodiscard]] constexpr std::uint32_t address() const { return address_; }

 private:
  explicit constexpr FlashBlock(std::uint32_t address) : address_{address} {}

  std::uint32_t address_;
};

using FlashSector = FlashBlock<4096>;
using FlashPage = FlashBlock<256>;

class Flash {
 public:
  using Result = std::expected<void, FlashError>;
  using PageData = std::array<std::uint8_t, FlashPage::kSize>;

  /// What a word of erased flash reads as. It is not all ones.
  static constexpr std::uint32_t kErased = 0xE339'E339;

  /// The longest that each can take, from the datasheet. Interrupts are masked meanwhile.
  static constexpr std::chrono::milliseconds kLongestErase{16};
  static constexpr std::chrono::milliseconds kLongestProgram{2};

  [[nodiscard]] static std::uint32_t word(std::uint32_t address);

  [[nodiscard]] static Result erase(FlashSector sector);

  /// Programs a page that has been erased.
  [[nodiscard]] static Result program(FlashPage page,
                                      std::span<const std::uint8_t, FlashPage::kSize> data);
};

}  // namespace dseg::chip
