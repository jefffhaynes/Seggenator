#pragma once

#include <array>
#include <cstdint>

#include "chip/dma.hpp"
#include "chip/interval_timer.hpp"

namespace dseg::chip {

/// Which code runs for which interrupt. The start-up code makes the vector table from it. The USB
/// controller's interrupt is not here: the USB stack brings its own entry for that.
class InterruptTable {
 public:
  struct Entry {
    Interrupt interrupt;
    void (*handle)();
  };

  static constexpr std::array kEntries{
      Entry{.interrupt = kUsart1ReceiveDma.interrupt(),
            .handle = [] { kUsart1ReceiveDma.handle_interrupt(); }},
      Entry{.interrupt = kUart4ReceiveDma.interrupt(),
            .handle = [] { kUart4ReceiveDma.handle_interrupt(); }},
      Entry{.interrupt = IntervalTimer::kInterrupt, .handle = IntervalTimer::handle_interrupt},
  };
};

}  // namespace dseg::chip
