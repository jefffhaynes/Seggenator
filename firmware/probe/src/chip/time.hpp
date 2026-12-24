/// Time, counted in core clock cycles by SysTick.

#pragma once

#include <chrono>
#include <cstdint>
#include <ratio>
#include <utility>

#include "chip/clock_tree.hpp"
#include "chip/register.hpp"

namespace dseg::chip {

/// SysTick's low word, free-running at the core clock. It wraps every 29.8 s at 144 MHz, so it
/// measures intervals shorter than that and nothing else; `Deadline` is the usual way to use it.
template <std::uint32_t kTicksPerSecond>
class CoreClock {
 public:
  using rep = std::uint32_t;
  using period = std::ratio<1, kTicksPerSecond>;
  using duration = std::chrono::duration<rep, period>;
  using time_point = std::chrono::time_point<CoreClock>;
  static constexpr bool is_steady = true;

  static void start();

  [[nodiscard, gnu::always_inline]] static time_point now() {
    return time_point{duration{RawRegister{kCounter}.read()}};
  }

  /// Busy-waits for `time`, however long, and keeps the watchdog fed.
  static void wait(std::chrono::microseconds time);

 private:
  static constexpr std::uint32_t kCounter = 0xE000'F008;
};

/// A moment that a wait on `Clock` must not outlast.
template <typename Clock>
class DeadlineOn {
 public:
  /// How long to wait at most. One that is longer than `Clock` can measure does not compile.
  class Limit {
   public:
    /// Implicit, so that a constant from `<chrono>` will do wherever this is wanted.
    template <typename Rep, typename Period>
    // NOLINTNEXTLINE(google-explicit-constructor,misc-explicit-constructor)
    consteval Limit(std::chrono::duration<Rep, Period> time)
        : time_{std::chrono::duration_cast<typename Clock::duration>(time)} {
      if (time > Clock::duration::max()) {
        std::unreachable();
      }
    }

    /// The shorter one of this and a `time` that is only known when the program runs.
    [[nodiscard]] constexpr Limit or_less(std::chrono::microseconds time) const {
      return Limit{time < time_ ? std::chrono::duration_cast<typename Clock::duration>(time)
                                : time_};
    }

   private:
    friend class DeadlineOn;
    explicit constexpr Limit(Clock::duration time) : time_{time} {}

    Clock::duration time_;
  };

  explicit DeadlineOn(Limit limit) : start_{Clock::now()}, limit_{limit} {}

  [[nodiscard]] bool expired() const { return Clock::now() - start_ >= limit_.time_; }

 private:
  Clock::time_point start_;
  Limit limit_;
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
