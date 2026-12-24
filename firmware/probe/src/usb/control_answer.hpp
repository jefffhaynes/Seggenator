#pragma once

#include <cstdint>
#include <span>

#include <tusb.h>

namespace dseg::usb {

/// Only for the files that take TinyUSB's types.
class ControlAnswer {
 public:
  /// Answers a control request that reads. `data` has to stay as it is until the host has it.
  [[nodiscard]] static bool send(std::uint8_t port, const tusb_control_request_t* request,
                                 std::span<const std::uint8_t> data) {
    // The library takes a pointer to non-const, but only reads from it in this direction.
    // NOLINTNEXTLINE(cppcoreguidelines-pro-type-const-cast)
    return tud_control_xfer(port, request, const_cast<std::uint8_t*>(data.data()),
                            static_cast<std::uint16_t>(data.size()));
  }
};

}  // namespace dseg::usb
