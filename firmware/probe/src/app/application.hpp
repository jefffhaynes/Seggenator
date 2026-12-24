#pragma once

#include <optional>

#include "board/serial_port.hpp"
#include "board/target_supply.hpp"
#include "chip/fault_log.hpp"
#include "chip/time.hpp"
#include "chip/unique_id.hpp"
#include "debug/dap.hpp"
#include "debug/native_protocol.hpp"
#include "debug/session.hpp"
#include "debug/trace.hpp"
#include "usb/device.hpp"

namespace dseg::app {

/// The firmware: everything runs from one loop, one piece at a time, so nothing needs a lock.
///
/// A pass of the loop has to stay well under `Watchdog::kLongestSilence`. Commands that take
/// longer feed the watchdog themselves.
class Application {
 public:
  Application(const chip::UniqueId& unique_id, const chip::StartReport& start_report);

  /// Starts, then steps for good.
  [[noreturn]] void run();

  /// Connects to USB.
  void start();
  /// One pass of the loop.
  void step();

 private:
  void serve_dap();
  void serve_native();
  void forward_trace();
  void bridge_serial_port();
  [[noreturn]] void enter_bootloader();

  chip::UniqueId unique_id_;
  board::TargetSupply target_supply_;
  board::SerialPort serial_port_;
  debug::Session session_;
  debug::Trace trace_;
  debug::Dap dap_;
  debug::NativeProtocol native_;
  usb::Device usb_;
  bool bootloader_requested_ = false;
  /// Until it has expired, going down counts as a failed start. See `FailedStarts`.
  std::optional<chip::Deadline> probation_;
};

}  // namespace dseg::app
