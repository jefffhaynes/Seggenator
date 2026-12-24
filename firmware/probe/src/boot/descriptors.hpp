/// What the bootloader tells a USB host about itself: one interface, for DFU 1.1, on a device of
/// its own.
///
/// Its Microsoft OS 2.0 descriptors have Windows bind WinUSB to the whole device, so `dfu-util`
/// works there with nothing to install. They have no part for each function, as the application's
/// have: Windows reads those only for a device with several.

#pragma once

#include <cstdint>

#include "usb/device_description.hpp"

namespace dseg::boot {

class Descriptors {
 public:
  /// The most that a host may send in one block. More makes updates faster and takes as much RAM.
  static constexpr std::uint16_t kBlockSize = 2048;

  static constinit const usb::DeviceDescription kDescription;
};

}  // namespace dseg::boot
