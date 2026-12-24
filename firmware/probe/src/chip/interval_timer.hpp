#pragma once

#include <chrono>

#include "chip/interrupt.hpp"
#include "core/callback.hpp"

namespace dseg::chip {

/// Runs a task again and again for as long as it lives, whatever the program is doing: from the
/// interrupt of the basic timer TIM6. There can only be one at a time.
///
/// Everything else waits while the task runs, other interrupts included, so it has to be short.
class IntervalTimer {
 public:
  /// The first time is after one `interval`, which may be up to 6.5 s. The clocks have to run.
  IntervalTimer(std::chrono::milliseconds interval, core::Callback task);
  ~IntervalTimer();
  IntervalTimer(const IntervalTimer&) = delete;
  IntervalTimer& operator=(const IntervalTimer&) = delete;

  static constexpr Interrupt kInterrupt{70};
  /// What the interrupt runs. The task may destroy the timer.
  static void handle_interrupt();

 private:
  core::Callback task_;
};

}  // namespace dseg::chip
