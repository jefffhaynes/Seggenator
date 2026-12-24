#pragma once

#include <cstdint>
#include <optional>

namespace dseg::boot {

/// Why the bootloader does not start the application.
enum class StayReason : std::uint8_t {
  Requested,  ///< The application asked for an update.
  Button,     ///< Somebody holds the BOOT button down.
  Missing,    ///< There is no application.
  Damaged,    ///< Its checksum is wrong.
  Failing,    ///< It has gone down several times in a row, right after it started.
};

/// What happens at every reset, before any clock is changed: look at the application, and start
/// it unless there is a reason not to.
class Launcher {
 public:
  /// How many times in a row an application may fail. With the last one, the bootloader stays.
  static constexpr std::uint32_t kFailuresAllowed = 3;

  /// Call it once after each reset: it clears the request and counts the failures.
  [[nodiscard]] static std::optional<StayReason> reason_to_stay();

  /// Leaves for the application, with the hardware as a reset leaves it but for the watchdog. That
  /// runs, so an application that hangs before it can start it is reset too, and counts as failed.
  [[noreturn]] static void start_application();
};

}  // namespace dseg::boot
