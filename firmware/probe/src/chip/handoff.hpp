/// What the application and the bootloader agree on.
///
/// The bootloader takes the first 32 KiB of flash and the application the next 96 KiB; the
/// linker scripts hold the same numbers. Together they fill the 128 KiB that the chip can read
/// at full speed.
///
/// The package ties BOOT0 low, so WCH's own ROM bootloader is out of reach. To update the
/// probe, the application leaves a request in the backup memory and resets the chip; the
/// bootloader finds the request, clears it, and waits for an update.

#pragma once

#include <cstdint>

#include "chip/backup_memory.hpp"
#include "chip/reset.hpp"

namespace dseg::chip {

class Handoff {
 public:
  static constexpr std::uint32_t kApplicationStart = 0x0000'8000;
  static constexpr std::uint32_t kApplicationEnd = 0x0002'0000;

  /// Restarts into the bootloader.
  [[noreturn]] static void enter_bootloader() {
    BackupMemory::open();
    BackupMemory::write(BackupMemory::Slot::BootRequest, kRequest);
    Reset::restart_chip();
  }

 private:
  static constexpr std::uint32_t kRequest = 0xB007'DF00;
};

}  // namespace dseg::chip
