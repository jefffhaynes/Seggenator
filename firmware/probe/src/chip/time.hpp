/// Time, counted in core clock cycles by SysTick.

#pragma once

#include <chrono>
#include <cstdint>
#include <ratio>

#include "chip/clock_tree.hpp"
#include "chip/register.hpp"

namespace dseg::chip {

/// SysTick's low word, free-running at the core clock. It wraps every 29.8 s, so it measures
/// intervals shorter than that and nothing else; `Deadline` is the usual way to use it.
class CycleClock {
 public:
  using rep = std::uint32_t;
  using period = std::ratio<1, ClockTree::kHclkHz>;
  using duration = std::chrono::duration<rep, period>;
  using time_point = std::chrono::time_point<CycleClock>;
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

/// A moment a wait must not outlast.
class Deadline {
 public:
  explicit Deadline(CycleClock::duration time) : start_{CycleClock::now()}, time_{time} {}

  [[nodiscard]] bool expired() const { return CycleClock::now() - start_ >= time_; }

 private:
  CycleClock::time_point start_;
  CycleClock::duration time_;
};

}  // namespace dseg::chip
