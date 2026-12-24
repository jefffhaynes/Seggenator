#pragma once

#include <array>
#include <string_view>

#include "board/identity.hpp"
#include "boot/launcher.hpp"
#include "boot/updater.hpp"

namespace dseg::boot {

/// The bootloader as a USB device, which hands the blocks of a DFU download to an `Updater`.
///
/// `start` and `poll` are the USB stack's side, so they are where it is: in `tinyusb.cpp`.
class Device {
 public:
  /// The updater and the text have to outlive the device.
  constexpr Device(Updater& updater, std::string_view serial_number, StayReason reason)
      : updater_{updater},
        names_{board::Identity::kManufacturer, board::Identity::kBootloaderProduct, serial_number,
               interface_name(reason)} {}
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

 private:
  /// The name of the DFU interface. It says why the bootloader runs, because `dfu-util --list`
  /// shows it.
  [[nodiscard]] static constexpr std::string_view interface_name(StayReason reason) {
    switch (reason) {
      case StayReason::Requested:
        return "Application (update asked for)";
      case StayReason::Button:
        return "Application (BOOT held down)";
      case StayReason::Missing:
        return "Application (there is none)";
      case StayReason::Damaged:
        return "Application (damaged)";
      case StayReason::Failing:
        return "Application (keeps failing)";
    }
    return "Application";
  }

  Updater& updater_;
  /// By number, from 1 on: those of `usb::CommonName`, then the interface's.
  std::array<std::string_view, 4> names_;
  bool detach_requested_ = false;
};

}  // namespace dseg::boot
