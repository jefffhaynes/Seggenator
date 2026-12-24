#pragma once

#include <cstdint>
#include <span>

#include "usb/descriptors.hpp"

namespace dseg::usb {

/// The parts of the USB stack that the interfaces use. The rest of the firmware does not see the
/// stack itself, which is a C library.
class Stack {
 public:
  /// Starts a transfer: fills `data` from an OUT endpoint, or sends it to an IN endpoint. The
  /// buffer has to stay alive until the stack reports the end. False if the endpoint is not
  /// open, or busy.
  [[nodiscard]] static bool transfer(Endpoint endpoint, std::span<std::uint8_t> data);
};

}  // namespace dseg::usb
