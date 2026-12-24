#pragma once

#include <cstdint>

namespace dseg::chip {

/// What made the chip start.
enum class ResetCause : std::uint8_t {
  PowerOn = 0,
  Software = 1,  ///< The firmware asked for it: a fault, or a restart into the bootloader.
  Watchdog = 2,
  Pin = 3,
  Other = 4,
};

class Reset {
 public:
  /// Resets the whole chip. The board's pull resistors then hold the target side safe until the
  /// firmware is back: nothing driven, target power off.
  [[noreturn]] static void restart_chip();

  /// Reads why the chip last started, and clears the flags for the next time.
  [[nodiscard]] static ResetCause take_cause();

  /// Whether software or a watchdog made one of the resets since the flags were last cleared.
  /// Leaves the flags for `take_cause`.
  [[nodiscard]] static bool caused_by_program();
};

}  // namespace dseg::chip
