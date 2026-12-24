#pragma once

#include <cstdint>

namespace dseg::chip {

/// A few words that keep their value through a reset, though not through a power cycle: the
/// backup domain's data registers. The bootloader and the application share them, and neither
/// one's start-up code touches them.
class BackupMemory {
 public:
  enum class Slot : std::uint8_t {
    BootRequest,  ///< Asks the bootloader to wait for an update. See `Handoff`.
    FaultKind,    ///< The rest hold the last fault. See `FaultLog`.
    FaultAddress,
    FaultDetail,
    FailedStarts,  ///< How often the application failed in a row. See `FailedStarts`.
  };

  /// Makes the slots writable. Reading and writing need this once after each reset.
  static void open();
  /// Protects the slots again and leaves the hardware as a reset does.
  static void close();

  [[nodiscard]] static std::uint32_t read(Slot slot);
  static void write(Slot slot, std::uint32_t value);
};

}  // namespace dseg::chip
