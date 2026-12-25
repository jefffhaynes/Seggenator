#pragma once

#include <cstdint>
#include <span>

#include "usb/descriptors.hpp"

namespace dseg::usb {

/// The endpoints of the application's functions, as its interfaces use them. The rest of the
/// firmware does not see the USB stack itself, which is a C library.
class Endpoints {
 public:
  /// Starts a transfer: fills `data` from an OUT endpoint, or sends it to an IN endpoint. The
  /// buffer has to stay alive until the stack reports the end. False if the endpoint is not
  /// open, busy, or halted by the host.
  [[nodiscard]] static bool transfer(Endpoint endpoint, std::span<std::uint8_t> data);

  /// Drops the transfer under way on an open endpoint, without reporting its end, and makes the
  /// next packet the first of the two that take turns. Only when the host does the same.
  static void restart(Endpoint endpoint);
};

}  // namespace dseg::usb
