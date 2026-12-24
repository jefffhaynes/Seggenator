/// What the probe tells a USB host about itself.
///
/// | Function     | Interface | Endpoints                                        |
/// |--------------|-----------|--------------------------------------------------|
/// | CMSIS-DAP v2 | vendor    | bulk OUT for requests, bulk IN for answers, bulk IN for trace |
/// | DFU runtime  | DFU       | none; lets the host restart the probe into its bootloader |
///
/// Windows binds its own WinUSB driver to an interface, with nothing to install, only if the
/// Microsoft OS 2.0 descriptors ask for it. Without that, the interface has no driver there.

#pragma once

#include <cstddef>
#include <cstdint>
#include <span>

namespace dseg::usb {

enum class Interface : std::uint8_t { CmsisDap, DfuRuntime, Count };

enum class Endpoint : std::uint8_t {
  DapRequest = 0x01,
  DapAnswer = 0x81,
  DapTrace = 0x82,
};

enum class String : std::uint8_t { Languages, Manufacturer, Product, SerialNumber, CmsisDap, Dfu };

enum class Speed : std::uint8_t { Full, High };

class Descriptors {
 public:
  /// The vendor request with which a host reads `microsoft_os`.
  static constexpr std::uint8_t kMicrosoftRequest = 0x20;

  [[nodiscard]] static std::span<const std::uint8_t> device();
  /// What would change at the other speed.
  [[nodiscard]] static std::span<const std::uint8_t> device_qualifier();
  [[nodiscard]] static std::span<const std::uint8_t> configuration(Speed speed);
  /// Lists the optional capabilities: the Microsoft OS 2.0 descriptors.
  [[nodiscard]] static std::span<const std::uint8_t> binary_object_store();
  [[nodiscard]] static std::span<const std::uint8_t> microsoft_os();
};

}  // namespace dseg::usb
