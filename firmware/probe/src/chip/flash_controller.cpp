#include "chip/flash_controller.hpp"

#include <chrono>

#include "chip/time.hpp"
#include "chip/watchdog.hpp"

namespace dseg::chip {
namespace {

struct Status {
  std::uint32_t busy : 1;
  std::uint32_t word_busy : 1;
  std::uint32_t reserved_2 : 2;
  /// This and `done` are cleared by writing 1.
  std::uint32_t protection_error : 1;
  std::uint32_t done : 1;
  std::uint32_t reserved_6 : 1;
  std::uint32_t enhanced_read : 1;
  std::uint32_t reserved_8 : 24;
};

constexpr RawRegister kKey{0x4002'2004};
constexpr RawRegister kOptionKey{0x4002'2008};
constexpr Register<Status> kStatus{0x4002'200C};
constexpr RawRegister kAddress{0x4002'2014};
constexpr RawRegister kPageModeKey{0x4002'2024};

constexpr std::uint32_t kFirstKey = 0x4567'0123;
constexpr std::uint32_t kSecondKey = 0xCDEF'89AB;

/// The datasheet has no time for erasing the option bytes. Giving up on that too early would leave
/// them erased, so this is far longer than anything else takes, and within the watchdog's patience.
constexpr std::chrono::milliseconds kPatience{500};
static_assert(kPatience >= 10 * Flash::kLongestErase);
static_assert(kPatience <= Watchdog::kLongestSilence / 2);

}  // namespace

FlashController::FlashController()
    // After a reset the controller is idle and locked. If it is not, it got stuck earlier.
    : usable_{kStatus.read().busy == 0 && kControl.read().locked == 1} {
  if (!usable_) {
    return;
  }
  kKey.write(kFirstKey);
  kKey.write(kSecondKey);
  kPageModeKey.write(kFirstKey);
  kPageModeKey.write(kSecondKey);
}

FlashController::~FlashController() {
  change([](Control& control) {
    control.options_unlocked = 0;
    control.page_mode_locked = 1;
    control.locked = 1;
  });
}

bool FlashController::unlocked() const {
  const Control control = kControl.read();
  return usable_ && control.locked == 0 && control.page_mode_locked == 0;
}

bool FlashController::unlock_options() {
  kOptionKey.write(kFirstKey);
  kOptionKey.write(kSecondKey);
  return kControl.read().options_unlocked == 1;
}

void FlashController::set_address(std::uint32_t address) { kAddress.write(address); }

Flash::Result FlashController::finish() {
  if (const Flash::Result result = wait_until([] { return kStatus.read().busy == 0; }); !result) {
    return result;
  }
  const Status status = kStatus.read();
  kStatus.write({
      .busy = 0,
      .word_busy = 0,
      .reserved_2 = 0,
      .protection_error = 1,
      .done = 1,
      .reserved_6 = 0,
      .enhanced_read = 0,
      .reserved_8 = 0,
  });
  if (status.protection_error == 1) {
    return std::unexpected{FlashError::Protected};
  }
  return {};
}

Flash::Result FlashController::accept_word() {
  return wait_until([] { return kStatus.read().word_busy == 0; });
}

Flash::Result FlashController::wait_until(std::predicate auto ready) {
  const UpdateDeadline deadline{kPatience};
  while (!ready()) {
    if (deadline.expired()) {
      usable_ = false;
      return std::unexpected{FlashError::Timeout};
    }
  }
  return {};
}

}  // namespace dseg::chip
