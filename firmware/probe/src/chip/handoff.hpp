/// What the application and the bootloader agree on.
///
/// The bootloader takes the first 32 KiB of flash and the application the next 96 KiB; the
/// linker scripts hold the same numbers. Together they fill the 128 KiB that the chip can read
/// at full speed. The bootloader keeps the application's length and checksum in the last page.
///
/// The package ties BOOT0 low, so WCH's own ROM bootloader is out of reach. To update the
/// probe, the application leaves a request in the backup memory and resets the chip; the
/// bootloader finds the request, clears it, and waits for an update. The Rust firmware in
/// `firmware/probe-hs` and `firmware/probe-hs-boot` makes and understands the same request.

#pragma once

#include <cstdint>

#include "chip/backup_memory.hpp"
#include "chip/reset.hpp"

namespace dseg::chip {

class Handoff {
 public:
  static constexpr std::uint32_t kApplicationStart = 0x0000'8000;
  static constexpr std::uint32_t kApplicationEnd = 0x0001'FF00;
  /// The page that `boot::Image` describes the application in.
  static constexpr std::uint32_t kImageRecord = kApplicationEnd;
  static constexpr std::uint32_t kFlashEnd = 0x0002'0000;

  enum class Request : std::uint8_t {
    None,
    Update,            ///< Wait for an update.
    StartApplication,  ///< The bootloader's to itself: start what it has just written.
  };

  /// Restarts into the bootloader.
  [[noreturn]] static void enter_bootloader() { restart_with(kUpdate); }

  /// Restarts the bootloader into the application.
  [[noreturn]] static void restart_application() { restart_with(kStartApplication); }

  /// Reads and clears the request. Needs `BackupMemory::open`.
  [[nodiscard]] static Request take_request() {
    const std::uint32_t request = BackupMemory::read(BackupMemory::Slot::BootRequest);
    BackupMemory::write(BackupMemory::Slot::BootRequest, 0);
    switch (request) {
      case kUpdate:
        return Request::Update;
      case kStartApplication:
        return Request::StartApplication;
      default:
        return Request::None;
    }
  }

 private:
  static constexpr std::uint32_t kUpdate = 0xB007'DF00;
  static constexpr std::uint32_t kStartApplication = 0xB007'A440;

  [[noreturn]] static void restart_with(std::uint32_t request) {
    BackupMemory::open();
    BackupMemory::write(BackupMemory::Slot::BootRequest, request);
    Reset::restart_chip();
  }
};

}  // namespace dseg::chip
