/// What the bootloader tells a USB host about itself: one interface, for DFU 1.1, on a device of
/// its own.
///
/// Its Microsoft OS 2.0 descriptors have Windows bind WinUSB to the whole device, so `dfu-util`
/// works there with nothing to install. They have no part for each function, as the application's
/// have: Windows reads those only for a device with several.

#pragma once

#include <cstddef>
#include <cstdint>
#include <span>

namespace dseg::boot {

enum class String : std::uint8_t { Languages, Manufacturer, Product, SerialNumber, Application };

class Descriptors {
 public:
  /// The vendor request with which a host reads `microsoft_os`.
  static constexpr std::uint8_t kMicrosoftRequest = 0x20;

  /// The most that a host may send in one block. More makes updates faster and takes as much RAM.
  static constexpr std::uint16_t kBlockSize = 2048;

  [[nodiscard]] static std::span<const std::uint8_t> device();
  [[nodiscard]] static std::span<const std::uint8_t> device_qualifier();
  /// The same at every speed, because the interface has no endpoints.
  [[nodiscard]] static std::span<const std::uint8_t> configuration();
  [[nodiscard]] static std::span<const std::uint8_t> binary_object_store();
  [[nodiscard]] static std::span<const std::uint8_t> microsoft_os();
};

}  // namespace dseg::boot
