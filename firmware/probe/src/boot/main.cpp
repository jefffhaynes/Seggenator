#include "boot/bootloader.hpp"
#include "boot/launcher.hpp"
#include "core/permanent.hpp"

using dseg::boot::Bootloader;
using dseg::boot::Launcher;
using dseg::core::Permanent;

int main() {
  const auto reason = Launcher::reason_to_stay();
  if (!reason) {
    Launcher::start_application();
  }
  // Static because it is too big for the stack.
  static constinit Permanent<Bootloader> bootloader;
  bootloader.create(*reason).run();
}
