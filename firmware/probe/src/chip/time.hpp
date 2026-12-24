/// Time, counted in core clock cycles by SysTick.

#pragma once

#include <chrono>
#include <cstdint>
#include <ratio>

#include "chip/clock_tree.hpp"
#include "chip/register.hpp"

namespace dseg::chip {

/// SysTick's low word, free-running at the core clock of `kHz` hertz. It wraps every 29.8 s at
/// 144 MHz, so it measures intervals shorter than that and nothing else; `Deadline` is the usual
/// way to use it.
template <std::uint32_t kHz>
class CoreClock {
 public:
  using rep = std::uint32_t;
  using period = std::ratio<1, kHz>;
  using duration = std::chrono::duration<rep, period>;
  using time_point = std::chrono::time_point<CoreClock>;
  static constexpr bool is_steady = true;

  static void start();

  [[nodiscard, gnu::always_inline]] static time_point now() {
    return time_point{duration{RawRegister{kCounter}.read()}};
  }

  /// Busy-waits. Anything longer than a few milliseconds has to feed the watchdog and so
  /// belongs in `Watchdog::wait`.
  static void wait(duration time);

 private:
  static constexpr std::uint32_t kCounter = 0xE000'F008;
};

/// A moment that a wait on `Clock` must not outlast.
template <typename Clock>
class DeadlineOn {
 public:
  explicit DeadlineOn(Clock::duration time) : start_{Clock::now()}, time_{time} {}

  [[nodiscard]] bool expired() const { return Clock::now() - start_ >= time_; }

 private:
  Clock::time_point start_;
  Clock::duration time_;
};

/// The application's clock.
using CycleClock = CoreClock<ClockTree::kHclkHz>;
using Deadline = DeadlineOn<CycleClock>;

/// The bootloader's, whose core runs slower.
using UpdateClock = CoreClock<ClockTree::kUpdateHclkHz>;
using UpdateDeadline = DeadlineOn<UpdateClock>;

extern template class CoreClock<ClockTree::kHclkHz>;
extern template class CoreClock<ClockTree::kUpdateHclkHz>;

}  // namespace dseg::chip
