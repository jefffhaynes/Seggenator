#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <string_view>
#include <utility>

#include "board/identity.hpp"
#include "usb/dap_interface.hpp"
#include "usb/descriptors.hpp"
#include "usb/native_interface.hpp"
#include "usb/serial_interface.hpp"
#include "usb/stream_sender.hpp"

namespace dseg::usb {

/// The probe as a USB device: its interfaces, and what the USB stack reports about them.
///
/// `start` and `poll` are the stack's side, so they are where it is: in `tinyusb.cpp`.
class Device {
 public:
  /// `serial_number` has to outlive the device.
  explicit constexpr Device(std::string_view serial_number)
      : names_{board::Identity::kManufacturer,
               board::Identity::kProduct,
               serial_number,
               "CMSIS-DAP v2 Interface",
               "probe-hs native",
               "probe-hs serial port",
               "probe-hs DFU"} {}
  Device(const Device&) = delete;
  Device& operator=(const Device&) = delete;
  ~Device() = default;

  /// Connects to the bus. False if the stack refuses, which would be a mistake in its
  /// configuration.
  [[nodiscard]] bool start();

  /// Handles what has happened on the bus since the last call. Call it often: until it runs,
  /// the host's control requests go unanswered.
  void poll();

  /// Whether a computer has the device configured and is awake.
  ///
  /// The probe can't tell whether its cable has been pulled if something else keeps it powered.
  /// All it notices is that the bus has gone quiet, as it does when the computer sleeps.
  [[nodiscard]] bool in_use() const { return configured_ && !suspended_; }

  [[nodiscard]] DapInterface& dap() { return dap_; }
  [[nodiscard]] StreamSender& trace() { return trace_; }
  [[nodiscard]] NativeInterface& native() { return native_; }
  [[nodiscard]] SerialInterface& serial() { return serial_; }

  /// Whether the host has asked for the bootloader through DFU.
  [[nodiscard]] bool detach_requested() const { return detach_requested_; }

  // What the USB stack reports.

  /// The host has configured the device, and the endpoints of the function that starts with `first`
  /// are open. False if its interface could not get ready.
  [[nodiscard]] bool opened(Interface first, Speed speed);
  /// A transfer has ended, after `length` bytes.
  void transfer_done(Endpoint endpoint, std::size_t length);
  /// The host wants an endpoint to start over, or every one of an interface, as a program may when
  /// it takes over from another. This drops what the last one has left behind.
  void restart(Endpoint endpoint);
  void restart(Interface interface);
  /// The bus was reset, or the host has turned the configuration off. Whatever was under way is
  /// gone.
  void reset();
  /// Nothing has moved on the bus for 3 ms, not even the host's clock.
  void suspend() { suspended_ = true; }
  void resume() { suspended_ = false; }
  void request_detach() { detach_requested_ = true; }

 private:
  /// By number, from 1 on: those of `CommonName`, then those of `FunctionName`.
  std::array<std::string_view, std::to_underlying(FunctionName::Dfu)> names_;
  DapInterface dap_;
  /// Enough for 2.7 Mbit/s while a debugger sends the longest requests at the default clock.
  alignas(4) std::array<std::uint8_t, 3'072> trace_data_{};
  StreamSender trace_{Endpoint::DapTrace, trace_data_};
  NativeInterface native_;
  SerialInterface serial_;
  bool detach_requested_ = false;
  bool configured_ = false;
  bool suspended_ = false;
};

}  // namespace dseg::usb
