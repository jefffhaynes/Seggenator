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
#include "platform.hpp"
#include "usb/descriptors.hpp"
#include "usb/device.hpp"
#include "usb/stack.hpp"

#include <class/cdc/cdc.h>
#include <device/usbd_pvt.h>
#include <tusb.h>

namespace dseg::usb {
namespace {

/// The chip has one USB port that the board uses.
constexpr std::uint8_t kPort = 0;

/// The device that `Device::start` was called on. The library's callbacks carry no context, so they
/// find it here.
constinit Device* active_device = nullptr;

/// TinyUSB's view of all functions but DFU. The library has classes of its own, but its vendor
/// class has one endpoint each way, where CMSIS-DAP has a second IN endpoint for trace data, and
/// its classes copy everything through FIFOs.
class Driver {
 public:
  static const usbd_class_driver_t kDriver;

  /// What the bus came up with. `Descriptors` has a configuration for each.
  static Speed speed() { return tud_speed_get() == TUSB_SPEED_HIGH ? Speed::High : Speed::Full; }

  /// Answers a control request that reads.
  static bool answer(std::uint8_t port, const tusb_control_request_t* request,
                     std::span<const std::uint8_t> data) {
    // The library takes a pointer to non-const, but only reads from it in this direction.
    // NOLINTNEXTLINE(cppcoreguidelines-pro-type-const-cast)
    return tud_control_xfer(port, request, const_cast<std::uint8_t*>(data.data()),
                            static_cast<std::uint16_t>(data.size()));
  }

 private:
  /// Returns how much of the configuration descriptor belongs to this driver: 0 if the
  /// interface is another's.
  static std::uint16_t open(std::uint8_t port, const tusb_desc_interface_t* interface,
                            std::uint16_t available) {
    const Interface first{interface->bInterfaceNumber};
    const std::uint16_t length = Descriptors::function_length(first);
    if (first == Interface::DfuRuntime || length == 0 || length > available) {
      return 0;
    }
    // The library hands over the whole descriptor, of `available` bytes: the function's other
    // descriptors follow the interface's. Each begins with its length and its type.
    // NOLINTBEGIN(cppcoreguidelines-pro-type-reinterpret-cast)
    std::span rest{reinterpret_cast<const std::uint8_t*>(interface), length};
    for (; !rest.empty(); rest = rest.subspan(rest[0])) {
      if (rest[1] == TUSB_DESC_ENDPOINT &&
          !usbd_edpt_open(port, reinterpret_cast<const tusb_desc_endpoint_t*>(rest.data()))) {
        return 0;
      }
    }
    // NOLINTEND(cppcoreguidelines-pro-type-reinterpret-cast)
    return active_device->opened(first, speed()) ? length : 0;
  }

  static bool transfer_done(std::uint8_t /*port*/, std::uint8_t address, xfer_result_t result,
                            std::uint32_t length) {
    active_device->transfer_done(Endpoint{address}, result == XFER_RESULT_SUCCESS ? length : 0);
    return true;
  }

  /// Handles the control requests to an interface or an endpoint. False stalls a request of the
  /// serial port's class, which tells the host that the probe does not have it or can't do it.
  static bool control(std::uint8_t port, std::uint8_t stage,
                      const tusb_control_request_t* request) {
    // The library has the request's type as a byte and, in a union with it, as bit fields.
    // NOLINTNEXTLINE(cppcoreguidelines-pro-type-union-access)
    const auto type = request->bmRequestType_bit;
    if (type.type == TUSB_REQ_TYPE_STANDARD) {
      restart(type.recipient, *request);
      return false;
    }
    return type.type == TUSB_REQ_TYPE_CLASS &&
           request->wIndex == std::to_underlying(Interface::SerialControl) &&
           control_serial(port, stage, request);
  }

  /// Starts endpoints over if that is what the host asks for. The library answers these requests
  /// itself, but leaves the endpoints and what waits in them to their owner.
  static void restart(unsigned recipient, const tusb_control_request_t& request) {
    const auto target = static_cast<std::uint8_t>(request.wIndex);
    if (recipient == TUSB_REQ_RCPT_INTERFACE && request.bRequest == TUSB_REQ_SET_INTERFACE &&
        request.wValue == 0) {
      active_device->restart(Interface{target});
    } else if (recipient == TUSB_REQ_RCPT_ENDPOINT && request.bRequest == TUSB_REQ_CLEAR_FEATURE) {
      active_device->restart(Endpoint{target});
    }
  }

  static bool control_serial(std::uint8_t port, std::uint8_t stage,
                             const tusb_control_request_t* request) {
    SerialInterface& serial = active_device->serial();
    switch (request->bRequest) {
      case CDC_REQUEST_SET_LINE_CODING:
        if (stage == CONTROL_STAGE_SETUP) {
          const auto offered = serial.room_for_line_coding();
          return request->wLength == offered.size() &&
                 tud_control_xfer(port, request, offered.data(), request->wLength);
        }
        return stage != CONTROL_STAGE_DATA || serial.accept_line_coding();
      case CDC_REQUEST_GET_LINE_CODING:
        return stage != CONTROL_STAGE_SETUP || answer(port, request, serial.line_coding());
      case CDC_REQUEST_SET_CONTROL_LINE_STATE:
        // The cable has no lines for DTR and RTS. Refusing them would upset hosts, though.
        return stage != CONTROL_STAGE_SETUP || tud_control_status(port, request);
      default:
        return false;
    }
  }
};

constexpr usbd_class_driver_t Driver::kDriver{
    .name = "probe",
    .init = [] {},
    .deinit = [] { return true; },
    .reset = [](std::uint8_t) { active_device->reset(); },
    .open = open,
    .control_xfer_cb = control,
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
        return make(active_device->serial_number());
      case String::CmsisDap:
        return make("CMSIS-DAP v2 Interface");
      case String::Native:
        return make("probe-hs native");
      case String::Serial:
        return make("probe-hs serial port");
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

bool Device::start() {
  active_device = this;
  chip::kUsbHighSpeed.enable();
  constexpr tusb_rhport_init_t kRole{.role = TUSB_ROLE_DEVICE, .speed = TUSB_SPEED_AUTO};
  return tusb_rhport_init(kPort, &kRole);
}

void Device::poll() {
  constexpr std::uint32_t kDoNotWait = 0;
  constexpr bool kNotInInterrupt = false;
  tud_task_ext(kDoNotWait, kNotInInterrupt);
}

bool Stack::transfer(Endpoint endpoint, std::span<std::uint8_t> data) {
  constexpr bool kNotInInterrupt = false;
  const std::uint8_t address = std::to_underlying(endpoint);
  return !usbd_edpt_stalled(kPort, address) &&
         usbd_edpt_xfer(kPort, address, data.data(), static_cast<std::uint16_t>(data.size()),
                        kNotInInterrupt);
}

void Stack::restart(Endpoint endpoint) {
  const std::uint8_t address = std::to_underlying(endpoint);
  usbd_edpt_stall(kPort, address);
  usbd_edpt_clear_stall(kPort, address);
}

}  // namespace dseg::usb

using dseg::usb::Descriptors;

// The functions TinyUSB calls. It looks for them by name.
extern "C" {

const usbd_class_driver_t* usbd_app_driver_get_cb(std::uint8_t* count) {
  *count = 1;
  return &dseg::usb::Driver::kDriver;
}

const std::uint8_t* tud_descriptor_device_cb() { return Descriptors::device().data(); }

const std::uint8_t* tud_descriptor_device_qualifier_cb() {
  return Descriptors::device_qualifier().data();
}

const std::uint8_t* tud_descriptor_configuration_cb(std::uint8_t index) {
  // There is one. The library refuses a request for another if it gets nothing here.
  return index == 0 ? Descriptors::configuration(dseg::usb::Driver::speed()).data() : nullptr;
}

const std::uint8_t* tud_descriptor_other_speed_configuration_cb(std::uint8_t index) {
  return index == 0 ? Descriptors::other_configuration(dseg::usb::Driver::speed()).data() : nullptr;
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
  return dseg::usb::Driver::answer(port, request, Descriptors::microsoft_os());
}

void tud_suspend_cb(bool /*may_wake_host*/) { dseg::usb::active_device->suspend(); }

void tud_resume_cb() { dseg::usb::active_device->resume(); }

void tud_dfu_runtime_reboot_to_dfu_cb() { dseg::usb::active_device->request_detach(); }

void tusb_check_failed_cb() { dseg::platform::Cpu::library_check_failed(); }

void tusb_time_delay_ms_api(std::uint32_t ms) {
  dseg::chip::CycleClock::wait(std::chrono::milliseconds{ms});
}

}  // extern "C"
