/// The boundary with TinyUSB, which is written in C: everything that has to be a C function or
/// takes the library's types is in this file and nowhere else.

#include <algorithm>
#include <array>
#include <cstdint>
#include <span>
#include <string_view>
#include <utility>

#include "board/identity.hpp"
#include "chip/peripheral.hpp"
#include "chip/time.hpp"
#include "usb/descriptors.hpp"
#include "usb/device.hpp"
#include "usb/stack.hpp"

#include <device/usbd_pvt.h>
#include <tusb.h>

namespace dseg::usb {
namespace {

/// The chip has one USB port that the board uses.
constexpr std::uint8_t kPort = 0;

/// TinyUSB's view of `DapInterface`. The library's own vendor class has one endpoint each way,
/// and CMSIS-DAP has a second IN endpoint for trace data.
class DapDriver {
 public:
  static const usbd_class_driver_t kDriver;

 private:
  static constexpr std::uint16_t kEndpoints = 3;
  static constexpr std::uint16_t kLength =
      sizeof(tusb_desc_interface_t) + (kEndpoints * sizeof(tusb_desc_endpoint_t));

  /// Returns how much of the configuration descriptor belongs to this driver: 0 if the
  /// interface is another's.
  static std::uint16_t open(std::uint8_t port, const tusb_desc_interface_t* interface,
                            std::uint16_t available) {
    if (interface->bInterfaceNumber != std::to_underlying(Interface::CmsisDap) ||
        available < kLength) {
      return 0;
    }
    // The library hands over the whole descriptor, of `available` bytes: the endpoints follow
    // the interface.
    // NOLINTBEGIN(cppcoreguidelines-pro-type-reinterpret-cast)
    // NOLINTBEGIN(cppcoreguidelines-pro-bounds-pointer-arithmetic)
    const auto* const first = reinterpret_cast<const tusb_desc_endpoint_t*>(interface + 1);
    // NOLINTEND(cppcoreguidelines-pro-bounds-pointer-arithmetic)
    // NOLINTEND(cppcoreguidelines-pro-type-reinterpret-cast)
    for (const tusb_desc_endpoint_t& endpoint : std::span{first, kEndpoints}) {
      if (!usbd_edpt_open(port, &endpoint)) {
        return 0;
      }
    }
    return Device::active().dap().opened(first->wMaxPacketSize) ? kLength : 0;
  }

  static bool transfer_done(std::uint8_t /*port*/, std::uint8_t address, xfer_result_t result,
                            std::uint32_t length) {
    DapInterface& dap = Device::active().dap();
    switch (Endpoint{address}) {
      case Endpoint::DapRequest:
        dap.request_arrived(result == XFER_RESULT_SUCCESS ? length : 0);
        return true;
      case Endpoint::DapAnswer:
        dap.answer_sent();
        return true;
      case Endpoint::DapTrace:
        return true;
    }
    return false;
  }
};

constexpr usbd_class_driver_t DapDriver::kDriver{
    .name = "CMSIS-DAP",
    .init = [] {},
    .deinit = [] { return true; },
    .reset = [](std::uint8_t) { Device::active().dap().reset(); },
    .open = open,
    .control_xfer_cb = [](std::uint8_t, std::uint8_t,
                          const tusb_control_request_t*) { return false; },
    .xfer_cb = transfer_done,
    .xfer_isr = nullptr,
    .sof = nullptr,
};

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
        return make(board::Identity::kProduct);
      case String::SerialNumber:
        return make(Device::active().serial_number());
      case String::CmsisDap:
        return make("CMSIS-DAP v2 Interface");
      case String::Dfu:
        return make("probe-hs DFU");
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

}  // namespace

constinit Device* Device::active_ = nullptr;

bool Device::start() {
  active_ = this;
  chip::kUsbHighSpeed.enable();
  constexpr tusb_rhport_init_t kRole{.role = TUSB_ROLE_DEVICE, .speed = TUSB_SPEED_AUTO};
  return tusb_rhport_init(kPort, &kRole);
}

void Device::poll() {
  constexpr std::uint32_t kDoNotWait = 0;
  constexpr bool kNotInInterrupt = false;
  tud_task_ext(kDoNotWait, kNotInInterrupt);
}

bool Device::configured() const { return tud_mounted(); }

bool Stack::transfer(Endpoint endpoint, std::span<std::uint8_t> data) {
  constexpr bool kNotInInterrupt = false;
  return usbd_edpt_xfer(kPort, std::to_underlying(endpoint), data.data(),
                        static_cast<std::uint16_t>(data.size()), kNotInInterrupt);
}

}  // namespace dseg::usb

using dseg::usb::Descriptors;
using dseg::usb::Device;
using dseg::usb::Speed;

// The functions TinyUSB calls. It looks for them by name.
extern "C" {

const usbd_class_driver_t* usbd_app_driver_get_cb(std::uint8_t* count) {
  *count = 1;
  return &dseg::usb::DapDriver::kDriver;
}

const std::uint8_t* tud_descriptor_device_cb() { return Descriptors::device().data(); }

const std::uint8_t* tud_descriptor_device_qualifier_cb() {
  return Descriptors::device_qualifier().data();
}

const std::uint8_t* tud_descriptor_configuration_cb(std::uint8_t /*index*/) {
  const Speed speed = tud_speed_get() == TUSB_SPEED_HIGH ? Speed::High : Speed::Full;
  return Descriptors::configuration(speed).data();
}

const std::uint8_t* tud_descriptor_bos_cb() { return Descriptors::binary_object_store().data(); }

const std::uint16_t* tud_descriptor_string_cb(std::uint8_t index, std::uint16_t /*language*/) {
  return dseg::usb::string_descriptor.make(dseg::usb::String{index});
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

void tud_dfu_runtime_reboot_to_dfu_cb() { Device::active().request_detach(); }

void tusb_time_delay_ms_api(std::uint32_t ms) {
  dseg::chip::CycleClock::wait(std::chrono::milliseconds{ms});
}

}  // extern "C"
