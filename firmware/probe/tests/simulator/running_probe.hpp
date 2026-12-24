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
  explicit RunningProbe(SwdTarget* target = nullptr) : model{target}, installed_{model} {
    board::Board::start();
    chip::CycleClock::start();
    chip::Watchdog::start();
  }

  ProbeModel model;

 private:
  platform::InstalledMachine installed_;
};

}  // namespace dseg::simulator
