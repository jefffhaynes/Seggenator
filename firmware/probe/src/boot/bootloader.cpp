#include "boot/bootloader.hpp"

#include <chrono>
#include <utility>

#include "board/board.hpp"
#include "chip/clock_tree.hpp"
#include "chip/fault_log.hpp"
#include "chip/handoff.hpp"
#include "chip/watchdog.hpp"

namespace dseg::boot {

using chip::ClockTree;
using chip::FaultKind;
using chip::FaultLog;
using chip::Watchdog;

void Bootloader::run() {
  start();
  while (true) {
    poll();
  }
}

void Bootloader::start() {
  board::Board::start();
  board::StatusLed::turn_on();
  Watchdog::start();
  if (const auto clocks = ClockTree::start(ClockTree::Speed::Update); !clocks) {
    FaultLog::record_and_restart({
        .kind = FaultKind::Clock,
        .address = 0,
        .detail = std::to_underlying(clocks.error()),
    });
  }
  chip::UpdateClock::start();
  if (!device_.start()) {
    FaultLog::record_and_restart({.kind = FaultKind::Usb, .address = 0, .detail = 0});
  }
}

void Bootloader::poll() {
  // Time for the host to ask how the update went. `dfu-util` does so after one second.
  constexpr std::chrono::seconds kLastWords{2};
  Watchdog::feed();
  device_.poll();
  if (!updater_.finished()) {
    restart_.reset();
  } else if (!restart_) {
    restart_.emplace(kLastWords);
  } else if (restart_->expired()) {
    chip::Handoff::restart_application();
  }
}

}  // namespace dseg::boot
