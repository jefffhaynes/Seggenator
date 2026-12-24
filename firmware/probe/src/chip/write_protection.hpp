#pragma once

#include "chip/flash.hpp"

namespace dseg::chip {

/// Which sectors the flash controller refuses to change. That is set in the option bytes, which
/// the chip reads when it resets, so a change counts from the next start.
///
/// It guards the bootloader against mistakes, not against an application that means harm: the
/// chip lets any program in machine mode rewrite the option bytes, and the application is one. It
/// can take the bootloader's protection away, or protect its own sectors so that they cannot be
/// updated.
///
/// The option bytes can only be erased all together. If the power fails before the first of them is
/// back, the chip takes itself for read-protected from then on: it still runs and still updates,
/// but a debugger has to erase all of it to get in again. The chip offers no way round that, so
/// this is for the rare occasion, not for every start.
class WriteProtection {
 public:
  /// Whether the option bytes are exactly as `cover_bootloader` leaves them.
  [[nodiscard]] static bool covers_bootloader();
  /// Protects the bootloader, and no other sector. The options that have nothing to do with
  /// protection stay as they are.
  [[nodiscard]] static Flash::Result cover_bootloader();

  /// Whether any of the application's sectors are protected. Nothing here does that.
  [[nodiscard]] static bool blocks_application();
  /// Takes that off, and leaves the bootloader's protection as it is.
  [[nodiscard]] static Flash::Result unblock_application();
};

}  // namespace dseg::chip
