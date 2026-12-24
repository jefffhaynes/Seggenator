#pragma once

#include "board/board.hpp"
#include "chip/clock_tree.hpp"
#include "chip/time.hpp"
#include "chip/unique_id.hpp"
#include "chip/watchdog.hpp"
#include "simulator/failure.hpp"
#include "simulator/probe_model.hpp"

namespace dseg::simulator {

/// A simulated probe on which the firmware has started the board, the clocks, the cycle counter
/// and the watchdog, as `main` does.
class RunningProbe {
 public:
  explicit RunningProbe(SwdTarget* target = nullptr) : model{target}, installed_{model} { start(); }
  explicit RunningProbe(JtagTarget* target) : model{target}, installed_{model} { start(); }

  ProbeModel model;

  /// The chip's number, read before the clocks started, as it has to be.
  [[nodiscard]] const chip::UniqueId& unique_id() const { return unique_id_; }

 private:
  static void start() {
    board::Board::start();
    if (!chip::ClockTree::start()) {
      throw Failure{"the clocks did not start"};
    }
    chip::CycleClock::start();
    chip::Watchdog::start();
  }

  platform::InstalledMachine installed_;
  chip::UniqueId unique_id_;
};

}  // namespace dseg::simulator
