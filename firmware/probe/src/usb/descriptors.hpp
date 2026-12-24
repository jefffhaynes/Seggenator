/// What the probe tells a USB host about itself.
///
/// | Function        | Interfaces     | Endpoints                                        |
/// |-----------------|----------------|--------------------------------------------------|
/// | CMSIS-DAP v2    | vendor         | bulk OUT for requests, bulk IN for answers, bulk IN for
/// trace | | native protocol | vendor         | bulk OUT for requests, bulk IN for answers       |
/// | serial port     | CDC, control and data | interrupt IN, which stays silent; bulk OUT and bulk
/// IN | | DFU runtime     | DFU            | none; lets the host restart the probe into its
/// bootloader |
///
/// Windows binds its own WinUSB driver to an interface, with nothing to install, only if the
/// Microsoft OS 2.0 descriptors ask for it. Without that, a vendor or DFU interface has no driver
/// there. The serial port gets one by its class.

#pragma once

#include <cstddef>
#include <cstdint>
#include <span>

namespace dseg::usb {

enum class Interface : std::uint8_t {
  CmsisDap,
  Native,
  SerialControl,
  SerialData,
  DfuRuntime,
  Count,
};

enum class Endpoint : std::uint8_t {
  DapRequest = 0x01,
  DapAnswer = 0x81,
  DapTrace = 0x82,
  NativeRequest = 0x03,
  NativeAnswer = 0x83,
  SerialFromHost = 0x04,
  SerialToHost = 0x84,
  SerialNotification = 0x85,
};

enum class String : std::uint8_t {
  Languages,
  Manufacturer,
  Product,
  SerialNumber,
  CmsisDap,
  Native,
  Serial,
  Dfu,
};

enum class Speed : std::uint8_t { Full, High };

class Descriptors {
 public:
  /// The vendor request with which a host reads `microsoft_os`.
  static constexpr std::uint8_t kMicrosoftRequest = 0x20;

  [[nodiscard]] static std::span<const std::uint8_t> device();
  /// What would change at the other speed.
  [[nodiscard]] static std::span<const std::uint8_t> device_qualifier();
  [[nodiscard]] static std::span<const std::uint8_t> configuration(Speed speed);
  /// What the configuration would be at the other speed than `speed`.
  [[nodiscard]] static std::span<const std::uint8_t> other_configuration(Speed speed);
  /// How many bytes of the configuration describe the function that `first` belongs to, from the
  /// descriptor of `first` on. 0 if `first` is not a function's first interface.
  [[nodiscard]] static std::uint16_t function_length(Interface first);
  /// The size of a full packet on a bulk endpoint.
  [[nodiscard]] static constexpr std::uint16_t bulk_packet_size(Speed speed) {
    return speed == Speed::High ? 512 : 64;
  }
  /// Lists the optional capabilities: the Microsoft OS 2.0 descriptors.
  [[nodiscard]] static std::span<const std::uint8_t> binary_object_store();
  [[nodiscard]] static std::span<const std::uint8_t> microsoft_os();
};

}  // namespace dseg::usb
