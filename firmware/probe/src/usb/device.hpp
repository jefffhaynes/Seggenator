#pragma once

#include <string_view>

#include "usb/dap_interface.hpp"

namespace dseg::usb {

/// The probe as a USB device.
///
/// There is one at most: the stack's callbacks carry no context, so they find it through
/// `active`.
class Device {
 public:
  /// `serial_number` has to outlive the device.
  explicit constexpr Device(std::string_view serial_number) : serial_number_{serial_number} {}
  Device(const Device&) = delete;
  Device& operator=(const Device&) = delete;
  ~Device() = default;

  /// Connects to the bus. False if the stack refuses, which would be a mistake in its
  /// configuration.
  [[nodiscard]] bool start();

  /// Handles what has happened on the bus since the last call. Call it often: until it runs,
  /// the host's control requests go unanswered.
  void poll();

  /// Whether a host has the device configured.
  [[nodiscard]] bool configured() const;

  [[nodiscard]] DapInterface& dap() { return dap_; }
  [[nodiscard]] std::string_view serial_number() const { return serial_number_; }

  /// Whether the host has asked for the bootloader through DFU.
  [[nodiscard]] bool detach_requested() const { return detach_requested_; }
  void request_detach() { detach_requested_ = true; }

  /// The device that `start` was called on.
  [[nodiscard]] static Device& active() { return *active_; }

 private:
  static constinit Device* active_;

  std::string_view serial_number_;
  DapInterface dap_;
  bool detach_requested_ = false;
};

}  // namespace dseg::usb
