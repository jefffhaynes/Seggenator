#pragma once

#include <optional>

#include "board/board.hpp"
#include "boot/device.hpp"
#include "boot/launcher.hpp"
#include "boot/updater.hpp"
#include "chip/time.hpp"
#include "chip/unique_id.hpp"

namespace dseg::boot {

/// The bootloader once it has decided to stay: waits for an application from the host, and
/// restarts the probe into it.
class Bootloader {
 public:
  explicit Bootloader(StayReason reason) : device_{updater_, unique_id_.text(), reason} {}

  [[noreturn]] void run();

  /// Starts the board, the clocks and USB. `run` begins with it. If the application is
  /// write-protected, it takes that off and restarts the chip into the bootloader instead.
  void start();
  /// One pass of the loop. Restarts the chip some time after an update, or when the host asks.
  void poll();

 private:
  chip::UniqueId unique_id_;
  board::StatusLed status_led_;
  Updater updater_;
  Device device_;
  std::optional<chip::UpdateDeadline> restart_;
};

}  // namespace dseg::boot
