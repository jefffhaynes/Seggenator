#pragma once

#include <cstdint>

namespace dseg::chip {

/// A few words that keep their value through a reset, though not through a power cycle: the
/// backup domain's data registers. The bootloader and the application share them, and neither
/// one's start-up code touches them.
///
/// They can be reached for as long as this lives. Afterwards they are protected again, and the
/// hardware is as a reset leaves it.
class BackupMemory {
 public:
  enum class Slot : std::uint8_t {
    BootRequest,  ///< Asks the bootloader to wait for an update. See `Handoff`.
    FaultKind,    ///< The rest hold the last fault. See `FaultLog`.
    FaultAddress,
    FaultDetail,
    FailedStarts,  ///< How often the application failed in a row. See `FailedStarts`.
  };

  BackupMemory();
  ~BackupMemory();
  BackupMemory(const BackupMemory&) = delete;
  BackupMemory& operator=(const BackupMemory&) = delete;

  [[nodiscard]] std::uint32_t read(Slot slot) const;
  void write(Slot slot, std::uint32_t value);
};

}  // namespace dseg::chip
