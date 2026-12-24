/// What the probe tells a USB host about itself.
///
// clang-format off: it would wrap the table.
/// | Function        | Interfaces            | Endpoints                                                           |
/// |-----------------|-----------------------|---------------------------------------------------------------------|
/// | CMSIS-DAP v2    | vendor                | bulk OUT for requests, bulk IN for answers, bulk IN for trace       |
/// | native protocol | vendor                | bulk OUT for requests, bulk IN for answers                          |
/// | serial port     | CDC, control and data | interrupt IN, which stays silent; bulk OUT and bulk IN              |
/// | DFU runtime     | DFU                   | none; lets the host restart the probe into its bootloader           |
// clang-format on
///
/// Windows binds its own WinUSB driver to an interface, with nothing to install, only if the
/// Microsoft OS 2.0 descriptors ask for it. Without that, a vendor or DFU interface has no driver
/// there. The serial port gets one by its class.

#pragma once

#include <cstddef>
#include <cstdint>
#include <utility>

#include "core/packet.hpp"
#include "usb/device_description.hpp"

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

/// The names of the functions, by their numbers. `Device` has them in this order.
enum class FunctionName : std::uint8_t {
  CmsisDap = std::to_underlying(CommonName::SerialNumber) + 1,
  Native,
  Serial,
  Dfu,
};

class Descriptors {
 public:
  static constinit const DeviceDescription kDescription;

  /// How many bytes of the configuration describe the function that `first` belongs to, from the
  /// descriptor of `first` on. 0 if `first` is not a function's first interface.
  [[nodiscard]] static std::uint16_t function_length(Interface first);
  /// The size of a full packet on a bulk endpoint.
  [[nodiscard]] static constexpr std::uint16_t bulk_packet_size(Speed speed) {
    return speed == Speed::High ? std::uint16_t{core::kLargestPacket} : std::uint16_t{64};
  }
};

}  // namespace dseg::usb
