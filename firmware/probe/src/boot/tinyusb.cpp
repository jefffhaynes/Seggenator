/// The bootloader's boundary with TinyUSB, which is written in C: everything that has to be a C
/// function or takes the library's types is in this file or in `usb/stack.cpp`, and nowhere else.

#include <chrono>
#include <cstdint>
#include <span>

#include "boot/descriptors.hpp"
#include "boot/device.hpp"
#include "boot/updater.hpp"
#include "chip/flash.hpp"
#include "chip/time.hpp"
#include "usb/stack.hpp"

#include <tusb.h>

namespace dseg::boot {
namespace {

static_assert(CFG_TUD_DFU_XFER_BUFSIZE == Descriptors::kBlockSize);

/// The device that `Device::start` was called on. The library's callbacks carry no context, so they
/// find it here.
constinit Device* active_device = nullptr;

/// The updater's results in DFU's terms.
class DfuStatus {
 public:
  static dfu_status_t of(const Updater::Result& result) {
    if (result) {
      return DFU_STATUS_OK;
    }
    switch (result.error()) {
      case UpdateError::WrongImage:
        return DFU_STATUS_ERR_TARGET;
      case UpdateError::TooLong:
      case UpdateError::OutOfOrder:
        return DFU_STATUS_ERR_ADDRESS;
      case UpdateError::NotStarted:
      case UpdateError::Incomplete:
        return DFU_STATUS_ERR_NOTDONE;
      case UpdateError::Erase:
        return DFU_STATUS_ERR_ERASE;
      case UpdateError::Program:
        return DFU_STATUS_ERR_PROG;
    }
    return DFU_STATUS_ERR_UNKNOWN;
  }
};

}  // namespace

bool Device::start() {
  active_device = this;
  return usb::Stack::start(Descriptors::kDescription, names_);
}

void Device::poll() { usb::Stack::poll(); }

}  // namespace dseg::boot

using dseg::boot::active_device;
using dseg::boot::Descriptors;
using dseg::boot::DfuStatus;
using dseg::chip::Flash;
using dseg::chip::FlashPage;

// The functions TinyUSB calls. It looks for them by name.
extern "C" {

/// How long the host should wait before it asks again, in milliseconds. If the work takes longer,
/// its question waits for the answer.
std::uint32_t tud_dfu_get_timeout_cb(std::uint8_t /*setting*/, std::uint8_t /*state*/) {
  // The most work is in the first block: two sectors to erase, and all but one page to program.
  constexpr std::uint32_t kPages = Descriptors::kBlockSize / FlashPage::kSize;
  constexpr auto kLongest = (2 * Flash::kLongestErase) + (kPages * Flash::kLongestProgram);
  return kLongest.count();
}

void tud_dfu_download_cb(std::uint8_t /*setting*/, std::uint16_t block, const std::uint8_t* data,
                         std::uint16_t length) {
  tud_dfu_finish_flashing(
      DfuStatus::of(active_device->updater().write(block, std::span{data, length})));
}

void tud_dfu_manifest_cb(std::uint8_t /*setting*/) {
  tud_dfu_finish_flashing(DfuStatus::of(active_device->updater().finish()));
}

void tud_dfu_abort_cb(std::uint8_t /*setting*/) { active_device->updater().abandon(); }

/// The host has configured the device, which it does after each reset of the bus. The reset has
/// ended any download.
void tud_mount_cb() { active_device->updater().abandon(); }

/// The host asks the device to leave DFU mode, and has had its answer.
void tud_dfu_detach_cb() { active_device->request_detach(); }

void tusb_time_delay_ms_api(std::uint32_t ms) {
  dseg::chip::UpdateClock::wait(std::chrono::milliseconds{ms});
}

}  // extern "C"
