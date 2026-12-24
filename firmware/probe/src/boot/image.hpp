#pragma once

#include <cstdint>
#include <span>

#include "chip/flash.hpp"

namespace dseg::boot {

/// The application in flash.
///
/// When the bootloader has written one, it notes the image's length and checksum in a page of
/// their own, the record, and checks them before each start. Images need no preparation for it.
class Image {
 public:
  enum class State : std::uint8_t {
    /// It matches its record. Or it has none, because a programmer wrote it through the test
    /// pads, and begins the way an application does.
    Good,
    Missing,
    /// It is not what the record describes: flash has changed, or a programmer has replaced the
    /// application and left the record of the old one behind.
    Damaged,
  };

  using PageData = std::span<const std::uint8_t, chip::FlashPage::kSize>;

  static constexpr std::uint32_t kStart = chip::Handoff::kApplicationStart;
  static constexpr std::uint32_t kLargest = chip::Handoff::kApplicationEnd - kStart;

  [[nodiscard]] static State state();

  /// Whether an image that begins with this page is a program for this place in flash. The
  /// bootloader's own image, for one, is not.
  [[nodiscard]] static bool belongs_here(PageData first_page);

  /// Erases the application's beginning and its record, to make way for another. If the power
  /// fails meanwhile, what is left counts as damaged or missing.
  [[nodiscard]] static chip::Flash::Result discard();

  /// Writes the record for an image of `length` bytes, whole pages, whose first page is still to
  /// be programmed. The record has to be erased.
  [[nodiscard]] static chip::Flash::Result describe(PageData first_page, std::uint32_t length);
};

}  // namespace dseg::boot
