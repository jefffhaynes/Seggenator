#pragma once

#include "chip/fault_log.hpp"
#include "chip/unique_id.hpp"
#include "debug/dap.hpp"
#include "debug/session.hpp"
#include "usb/device.hpp"

namespace dseg::app {

/// The firmware: everything runs from one loop, one piece at a time, so nothing needs a lock.
///
/// A pass of the loop has to stay well under `Watchdog::kLongestSilence`. Commands that take
/// longer feed the watchdog themselves.
class Application {
 public:
  explicit Application(const chip::StartReport& start_report);

  [[noreturn]] void run();

 private:
  void serve_dap();
  [[noreturn]] void enter_bootloader();

  chip::UniqueId unique_id_;
  debug::Session session_;
  debug::Dap dap_;
  usb::Device usb_;
  bool bootloader_requested_ = false;
};

}  // namespace dseg::app
