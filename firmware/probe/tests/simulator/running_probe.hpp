#pragma once

#include "board/board.hpp"
#include "chip/time.hpp"
#include "chip/watchdog.hpp"
#include "simulator/probe_model.hpp"

namespace dseg::simulator {

/// A simulated probe on which the firmware has started the board, the cycle counter and the
/// watchdog, as `main` does.
class RunningProbe {
 public:
  explicit RunningProbe(SwdTarget* target = nullptr) : model{target}, installed_{model} { start(); }
  explicit RunningProbe(JtagTarget* target) : model{target}, installed_{model} { start(); }

  ProbeModel model;

 private:
  static void start() {
    board::Board::start();
    chip::CycleClock::start();
    chip::Watchdog::start();
  }

  platform::InstalledMachine installed_;
};

}  // namespace dseg::simulator
