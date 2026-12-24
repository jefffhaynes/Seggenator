/// The bootloader's boundary with TinyUSB, which is written in C: everything that has to be a C
/// function or takes the library's types is in this file and nowhere else in the bootloader.

#include <algorithm>
#include <array>
#include <chrono>
#include <cstdint>
#include <span>
#include <string_view>

#include "board/identity.hpp"
#include "boot/descriptors.hpp"
#include "boot/device.hpp"
#include "boot/updater.hpp"
#include "chip/flash.hpp"
#include "chip/peripheral.hpp"
#include "chip/time.hpp"
#include "platform.hpp"

#include <tusb.h>

namespace dseg::boot {
namespace {

static_assert(CFG_TUD_DFU_XFER_BUFSIZE == Descriptors::kBlockSize);

/// A string descriptor, built when the host asks for one. The stack reads it before it asks for
/// another.
class StringDescriptor {
 public:
  const std::uint16_t* make(String id) {
    switch (id) {
      case String::Languages: {
        constexpr std::uint16_t kEnglish = 0x0409;
        units_[1] = kEnglish;
        return finish(1);
      }
      case String::Manufacturer:
        return make(board::Identity::kManufacturer);
      case String::Product:
        return make(board::Identity::kBootloaderProduct);
      case String::SerialNumber:
        return make(Device::active().serial_number());
      case String::Application:
        return make(Device::active().interface_name());
    }
    return nullptr;
  }

 private:
  const std::uint16_t* make(std::string_view text) {
    const std::size_t length = std::min(text.size(), units_.size() - 1);
    std::ranges::copy(text.substr(0, length), std::span{units_}.subspan(1).begin());
    return finish(length);
  }

  /// Puts the header in front of `length` characters.
  const std::uint16_t* finish(std::size_t length) {
    units_[0] = static_cast<std::uint16_t>((TUSB_DESC_STRING << 8) | (2 * (length + 1)));
    return units_.data();
  }

  std::array<std::uint16_t, 32> units_{};
};

constinit StringDescriptor string_descriptor;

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

constinit Device* Device::active_ = nullptr;

bool Device::start() {
  active_ = this;
  chip::kUsbHighSpeed.enable();
  constexpr std::uint8_t kPort = 0;
  constexpr tusb_rhport_init_t kRole{.role = TUSB_ROLE_DEVICE, .speed = TUSB_SPEED_AUTO};
  return tusb_rhport_init(kPort, &kRole);
}

void Device::poll() {
  constexpr std::uint32_t kDoNotWait = 0;
  constexpr bool kNotInInterrupt = false;
  tud_task_ext(kDoNotWait, kNotInInterrupt);
}

}  // namespace dseg::boot

using dseg::boot::Descriptors;
using dseg::boot::Device;
using dseg::boot::DfuStatus;
using dseg::chip::Flash;
using dseg::chip::FlashPage;

// The functions TinyUSB calls. It looks for them by name.
extern "C" {

const std::uint8_t* tud_descriptor_device_cb() { return Descriptors::device().data(); }

const std::uint8_t* tud_descriptor_device_qualifier_cb() {
  return Descriptors::device_qualifier().data();
}

const std::uint8_t* tud_descriptor_configuration_cb(std::uint8_t /*index*/) {
  return Descriptors::configuration().data();
}

const std::uint8_t* tud_descriptor_bos_cb() { return Descriptors::binary_object_store().data(); }

const std::uint16_t* tud_descriptor_string_cb(std::uint8_t index, std::uint16_t /*language*/) {
  return dseg::boot::string_descriptor.make(dseg::boot::String{index});
}

bool tud_vendor_control_xfer_cb(std::uint8_t port, std::uint8_t stage,
                                const tusb_control_request_t* request) {
  constexpr std::uint16_t kDescriptorIndex = 7;
  if (stage != CONTROL_STAGE_SETUP) {
    return true;
  }
  if (request->bRequest != Descriptors::kMicrosoftRequest || request->wIndex != kDescriptorIndex) {
    return false;
  }
  const auto descriptors = Descriptors::microsoft_os();
  // The library takes a pointer to non-const, but only reads from it in this direction.
  // NOLINTNEXTLINE(cppcoreguidelines-pro-type-const-cast)
  auto* const data = const_cast<std::uint8_t*>(descriptors.data());
  return tud_control_xfer(port, request, data, static_cast<std::uint16_t>(descriptors.size()));
}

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
      DfuStatus::of(Device::active().updater().write(block, std::span{data, length})));
}

void tud_dfu_manifest_cb(std::uint8_t /*setting*/) {
  tud_dfu_finish_flashing(DfuStatus::of(Device::active().updater().finish()));
}

void tud_dfu_abort_cb(std::uint8_t /*setting*/) { Device::active().updater().abandon(); }

/// The host has configured the device, which it does after each reset of the bus. The reset has
/// ended any download.
void tud_mount_cb() { Device::active().updater().abandon(); }

/// The host asks the device to leave DFU mode, and has had its answer.
void tud_dfu_detach_cb() { Device::active().request_detach(); }

void tusb_check_failed_cb() { dseg::platform::Cpu::library_check_failed(); }

void tusb_time_delay_ms_api(std::uint32_t ms) {
  dseg::chip::UpdateClock::wait(std::chrono::milliseconds{ms});
}

}  // extern "C"
