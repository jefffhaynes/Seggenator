#pragma once

#include <string_view>

#include "boot/launcher.hpp"
#include "boot/updater.hpp"

namespace dseg::boot {

/// The bootloader as a USB device, which hands the blocks of a DFU download to an `Updater`.
///
/// There is one at most: the USB stack's callbacks carry no context, so they find it through
/// `active`.
class Device {
 public:
  /// The updater and the text have to outlive the device.
  constexpr Device(Updater& updater, std::string_view serial_number, StayReason reason)
      : updater_{updater}, serial_number_{serial_number}, reason_{reason} {}
  Device(const Device&) = delete;
  Device& operator=(const Device&) = delete;
  ~Device() = default;

  /// Connects to the bus. False if the stack refuses, which would be a mistake in its
  /// configuration.
  [[nodiscard]] bool start();

  /// Handles what has happened on the bus since the last call, and writes a block that has
  /// arrived into flash.
  void poll();

  /// Whether the host has asked the bootloader to make way for the application.
  [[nodiscard]] bool detach_requested() const { return detach_requested_; }
  void request_detach() { detach_requested_ = true; }

  [[nodiscard]] Updater& updater() { return updater_; }
  [[nodiscard]] std::string_view serial_number() const { return serial_number_; }

  /// The name of the DFU interface. It says why the bootloader runs, because `dfu-util --list`
  /// shows it.
  [[nodiscard]] std::string_view interface_name() const;

  /// The device that `start` was called on.
  [[nodiscard]] static Device& active() { return *active_; }

 private:
  static constinit Device* active_;

  Updater& updater_;
  std::string_view serial_number_;
  StayReason reason_;
  bool detach_requested_ = false;
};

}  // namespace dseg::boot
