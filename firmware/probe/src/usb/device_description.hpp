#pragma once

#include <cstdint>
#include <span>

namespace dseg::usb {

enum class Speed : std::uint8_t { Full, High };

/// What a computer may ask any USB device about itself. `Stack` answers from this, both for the
/// application and for the bootloader.
struct DeviceDescription {
  /// The vendor request with which a host reads `microsoft_os`. The binary object store tells it.
  static constexpr std::uint8_t kMicrosoftRequest = 0x20;

  /// The descriptors of the one configuration at one speed.
  struct Configuration {
    std::span<const std::uint8_t> in_use;
    /// The same for a host that asks for it while the device runs at the other speed.
    std::span<const std::uint8_t> at_other_speed;
  };

  std::span<const std::uint8_t> device;
  /// What would change in `device` at the other speed.
  std::span<const std::uint8_t> qualifier;
  Configuration full_speed;
  Configuration high_speed;
  /// Lists the optional capabilities: the Microsoft OS 2.0 descriptors.
  std::span<const std::uint8_t> binary_object_store;
  std::span<const std::uint8_t> microsoft_os;

  [[nodiscard]] constexpr std::span<const std::uint8_t> configuration(Speed speed) const {
    return (speed == Speed::High ? high_speed : full_speed).in_use;
  }
  /// What the configuration would be at the other speed than `speed`.
  [[nodiscard]] constexpr std::span<const std::uint8_t> other_configuration(Speed speed) const {
    return (speed == Speed::High ? full_speed : high_speed).at_other_speed;
  }
};

/// The names that every device has, by their numbers. A device's others follow.
enum class CommonName : std::uint8_t { Manufacturer = 1, Product, SerialNumber };

}  // namespace dseg::usb
