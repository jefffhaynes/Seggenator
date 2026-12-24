#include "boot/launcher.hpp"

#include "board/board.hpp"
#include "boot/image.hpp"
#include "chip/backup_memory.hpp"
#include "chip/failed_starts.hpp"
#include "chip/handoff.hpp"
#include "chip/interrupt_lock.hpp"
#include "chip/reset.hpp"
#include "chip/watchdog.hpp"
#include "platform.hpp"

namespace dseg::boot {

using chip::BackupMemory;
using chip::FailedStarts;
using chip::Handoff;
using chip::Reset;

std::optional<StayReason> Launcher::reason_to_stay() {
  BackupMemory::open();
  const Handoff::Request request = Handoff::take_request();
  // The application only resets the chip without a request when something went wrong.
  const bool failed = request == Handoff::Request::None && Reset::caused_by_program();
  std::uint32_t failures = 0;
  if (failed) {
    failures = FailedStarts::add();
  } else {
    FailedStarts::clear();
  }

  if (request == Handoff::Request::Update) {
    return StayReason::Requested;
  }
  if (board::BootButton::held()) {
    return StayReason::Button;
  }
  switch (Image::state()) {
    case Image::State::Missing:
      return StayReason::Missing;
    case Image::State::Damaged:
      return StayReason::Damaged;
    case Image::State::Good:
      break;
  }
  if (failures >= kFailuresAllowed) {
    return StayReason::Failing;
  }
  return std::nullopt;
}

void Launcher::start_application() {
  BackupMemory::close();
  // The application turns interrupts on when it is ready for them.
  const chip::InterruptLock lock;
  chip::Watchdog::start();
  platform::Cpu::jump(Handoff::kApplicationStart);
}

}  // namespace dseg::boot
