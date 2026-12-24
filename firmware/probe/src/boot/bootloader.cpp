#include "boot/bootloader.hpp"

#include <chrono>
#include <utility>

#include "board/board.hpp"
#include "chip/clock_tree.hpp"
#include "chip/fault_log.hpp"
#include "chip/handoff.hpp"
#include "chip/watchdog.hpp"
#include "chip/write_protection.hpp"

namespace dseg::boot {

using chip::ClockTree;
using chip::FaultKind;
using chip::FaultLog;
using chip::Handoff;
using chip::Watchdog;
using chip::WriteProtection;

void Bootloader::run() {
  start();
  while (true) {
    poll();
  }
}

void Bootloader::start() {
  board::Board::start();
  status_led_.set(true);
  Watchdog::start();
  if (const auto clocks = ClockTree::start(ClockTree::Speed::Update); !clocks) {
    FaultLog::record_and_restart({
        .kind = FaultKind::Clock,
        .address = 0,
        .detail = std::to_underlying(clocks.error()),
    });
  }
  chip::UpdateClock::start();
  // An application that has write-protected itself still has to be replaceable. The change counts
  // from the next reset. If it does not work, restarting would never end, so this carries on.
  if (WriteProtection::blocks_application() && WriteProtection::unblock_application()) {
    Handoff::enter_bootloader();
  }
  if (!device_.start()) {
    FaultLog::record_and_restart({.kind = FaultKind::Usb, .address = 0, .detail = 0});
  }
}

void Bootloader::poll() {
  // Time for the host to ask how the update went. `dfu-util` does so after one second.
  constexpr chip::UpdateDeadline::Limit kLastWords{std::chrono::seconds{2}};
  Watchdog::feed();
  device_.poll();
  if (device_.detach_requested()) {
    Handoff::restart_application();
  }
  if (!updater_.finished()) {
    restart_.reset();
  } else if (!restart_) {
    restart_.emplace(kLastWords);
  } else if (restart_->expired()) {
    Handoff::restart_application();
  }
}

}  // namespace dseg::boot
