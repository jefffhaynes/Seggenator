/// What went wrong before the last reset.
///
/// A fault resets the probe instead of halting it. Halted, it would keep driving the debug pins
/// and the target's power as they were and drop off USB until somebody unplugged it. After a
/// reset it is back within a second, and this is how it can still say what happened.

#pragma once

#include <cstdint>
#include <optional>

#include "chip/reset.hpp"

namespace dseg::chip {

enum class FaultKind : std::uint8_t {
  None = 0,
  /// A failed check in the C++ library, such as an index past the end of a span. `address` is
  /// the code that made it, `detail` the line in the library.
  Assertion = 1,
  /// The core took an exception. `address` is the instruction, `detail` the core's cause code.
  Exception = 2,
  /// An interrupt arrived that has no handler. `detail` is its number.
  UnexpectedInterrupt = 3,
  /// The clocks did not start. `detail` is the `ClockError`.
  Clock = 4,
  /// The USB stack refused to start.
  Usb = 5,
};

struct Fault {
  FaultKind kind = FaultKind::None;
  std::uint32_t address = 0;
  std::uint32_t detail = 0;
};

/// Why the probe last started and, if a fault made it, which one.
struct StartReport {
  ResetCause cause = ResetCause::PowerOn;
  Fault fault;
};

class FaultLog {
 public:
  /// Records `fault` where the next start finds it, and resets the chip. Safe to call from any
  /// context, interrupts and exceptions included.
  [[noreturn]] static void record_and_restart(const Fault& fault);

  /// Reads and clears what the last run left behind. Call it once, early.
  [[nodiscard]] static StartReport take();
};

}  // namespace dseg::chip
