#pragma once

#include <chrono>
#include <cstdint>

#include "chip/backup_memory.hpp"

namespace dseg::chip {

/// How many times in a row the application has gone down soon after it started. The bootloader
/// counts, and stops starting an application that keeps doing so, because nobody could update a
/// probe that never stays up. The count is lost with the power, which gives the application
/// another chance.
class FailedStarts {
 public:
  /// An application that has run for this long calls `clear`. One that never does, such as the
  /// Rust firmware, is judged by all of its failures since the probe was plugged in.
  static constexpr std::chrono::seconds kProbation{10};

  /// Counts one more, and returns how many that makes.
  [[nodiscard]] static std::uint32_t add(BackupMemory& memory);
  static void clear(BackupMemory& memory);
};

}  // namespace dseg::chip
