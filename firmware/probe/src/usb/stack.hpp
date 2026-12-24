#pragma once

#include <span>
#include <string_view>

#include "usb/device_description.hpp"

namespace dseg::usb {

/// The USB stack, a C library, as far as both images use it in the same way: it runs the port and
/// tells the host what the device is. What the device does is up to each image, in its own
/// `tinyusb.cpp`.
class Stack {
 public:
  /// Connects a device to the bus. False if the stack refuses, which would be a mistake in its
  /// configuration.
  ///
  /// `names` begins with the one that has the number 1. The names, the span and `description` have
  /// to stay alive.
  [[nodiscard]] static bool start(const DeviceDescription& description,
                                  std::span<const std::string_view> names);

  /// Handles what has happened on the bus since the last call.
  static void poll();

  /// What the bus came up with.
  [[nodiscard]] static Speed speed();
};

}  // namespace dseg::usb
