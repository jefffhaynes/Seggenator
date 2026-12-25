#include <utility>

#include "app/application.hpp"
#include "board/board.hpp"
#include "chip/clock_tree.hpp"
#include "chip/fault_log.hpp"
#include "chip/time.hpp"
#include "chip/unique_id.hpp"
#include "chip/watchdog.hpp"
#include "core/permanent.hpp"

using dseg::app::Application;
using dseg::board::Board;
using dseg::chip::ClockTree;
using dseg::chip::CycleClock;
using dseg::chip::FaultKind;
using dseg::chip::FaultLog;
using dseg::chip::StartReport;
using dseg::chip::UniqueId;
using dseg::chip::Watchdog;
using dseg::core::Permanent;

int main() {
  // The pins first, so that the target side is defined while the clocks start.
  Board::start();
  Watchdog::start();
  const StartReport start_report = FaultLog::take();
  // The chip can't read this any more once it runs at full speed.
  const UniqueId unique_id;
  if (const auto clocks = ClockTree::start(); !clocks) {
    FaultLog::record_and_restart({
        .kind = FaultKind::Clock,
        .address = 0,
        .detail = std::to_underlying(clocks.error()),
    });
  }
  CycleClock::start();

  // Static because it is too big for the stack.
  static constinit Permanent<Application> application;
  application.create(unique_id, start_report).run();
}
