#pragma once

#include "chip/flash.hpp"

namespace dseg::chip {

/// The hardware's own guard over the bootloader: option bytes that make the flash controller
/// refuse to change its sectors, whoever asks.
///
/// The chip reads the option bytes when it resets, so a change counts from the next start.
/// Taking the protection off again takes a debugger on the board's test pads.
class WriteProtection {
 public:
  [[nodiscard]] static bool covers_bootloader();

  /// Protects the bootloader and leaves the other options as they are.
  ///
  /// The option bytes can only be erased all together. If power fails in the few milliseconds
  /// until they are back, the chip takes itself for read-protected: it still runs and still
  /// updates, but a debugger can no longer read it without erasing it. So this is for once in a
  /// probe's life, not for every start.
  [[nodiscard]] static Flash::Result cover_bootloader();
};

}  // namespace dseg::chip
