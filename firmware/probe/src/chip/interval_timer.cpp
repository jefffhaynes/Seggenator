#include "chip/interval_timer.hpp"

#include <cstdint>

#include "chip/clock_tree.hpp"
#include "chip/peripheral.hpp"
#include "chip/register.hpp"
#include "platform.hpp"

namespace dseg::chip {
namespace {

struct Control {
  std::uint32_t enable : 1;
  std::uint32_t reserved_1 : 31;
};

struct InterruptEnable {
  std::uint32_t update : 1;
  std::uint32_t reserved_1 : 31;
};

struct Status {
  std::uint32_t updated : 1;
  std::uint32_t reserved_1 : 31;
};

struct Events {
  std::uint32_t update : 1;
  std::uint32_t reserved_1 : 31;
};

constexpr Register<Control> kControl{0x4000'1000};
constexpr Register<InterruptEnable> kInterruptEnable{0x4000'100C};
constexpr Register<Status> kStatus{0x4000'1010};
constexpr Register<Events> kEvents{0x4000'1014};
constexpr RawRegister kPrescaler{0x4000'1028};
constexpr RawRegister kLimit{0x4000'102C};

/// Timers on a bus that divides the core's clock run at twice the bus's.
constexpr std::uint32_t kInputHz = 2 * ClockTree::kPclk1Hz;
using Tick = std::chrono::duration<std::uint32_t, std::ratio<1, 10'000>>;
constexpr std::uint32_t kDivider = kInputHz / Tick::period::den;

/// The timer that lives now, for the interrupt.
class Active {
 public:
  const IntervalTimer* timer = nullptr;
};

}  // namespace

IntervalTimer::IntervalTimer(std::chrono::milliseconds interval, core::Callback task)
    : task_{task} {
  platform::PerChip<Active>::object.timer = this;
  kTimer6.enable();
  kPrescaler.write(kDivider - 1);
  kLimit.write(std::chrono::duration_cast<Tick>(interval).count() - 1);
  // A new prescaler counts from the next update on. Asking for one sets the flag, too.
  kEvents.write({.update = 1, .reserved_1 = 0});
  kStatus.write({.updated = 0, .reserved_1 = 0});
  kInterruptEnable.write({.update = 1, .reserved_1 = 0});
  kControl.write({.enable = 1, .reserved_1 = 0});
  kInterrupt.enable();
}

IntervalTimer::~IntervalTimer() {
  kInterruptEnable.write({.update = 0, .reserved_1 = 0});
  kControl.write({.enable = 0, .reserved_1 = 0});
  platform::PerChip<Active>::object.timer = nullptr;
}

void IntervalTimer::handle_interrupt() {
  // The interrupt may have been on its way when the timer stopped.
  const IntervalTimer* const timer = platform::PerChip<Active>::object.timer;
  if (kStatus.read().updated == 0 || timer == nullptr) {
    return;
  }
  kStatus.write({.updated = 0, .reserved_1 = 0});
  const core::Callback task = timer->task_;
  task();
}

}  // namespace dseg::chip
