/// The part of the boundary with TinyUSB that both images share: starting the library, and the
/// functions through which it asks what the device is. It is compiled once for each image, with
/// that one's settings for the library.

#include "usb/stack.hpp"

#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <span>
#include <string_view>

#include "chip/peripheral.hpp"
#include "platform.hpp"
#include "usb/control_answer.hpp"

#include <tusb.h>

namespace dseg::usb {
namespace {

/// The device that the stack runs. The library's callbacks carry no context, so they find it here.
struct Active {
  const DeviceDescription* description = nullptr;
  std::span<const std::string_view> names;
};

constinit Active active;

/// A string descriptor, built when the host asks for one. The stack reads it before it asks for
/// another.
class StringDescriptor {
 public:
  /// The descriptor of the string with this number, or nothing if there is none.
  const std::uint16_t* make(std::uint8_t number) {
    constexpr std::uint16_t kEnglish = 0x0409;
    if (number == 0) {
      // Not a string, but the list of languages that the others come in.
      units_[1] = kEnglish;
      return finish(1);
    }
    if (number > active.names.size()) {
      return nullptr;
    }
    const std::string_view name = active.names[number - 1U].substr(0, units_.size() - 1);
    std::ranges::copy(name, std::span{units_}.subspan(1).begin());
    return finish(name.size());
  }

 private:
  /// Puts the header in front of `length` characters.
  const std::uint16_t* finish(std::size_t length) {
    units_[0] = static_cast<std::uint16_t>((TUSB_DESC_STRING << 8) | (2 * (length + 1)));
    return units_.data();
  }

  std::array<std::uint16_t, 32> units_{};
};

constinit StringDescriptor string_descriptor;

}  // namespace

bool Stack::start(const DeviceDescription& description, std::span<const std::string_view> names) {
  active.description = &description;
  active.names = names;
  chip::kUsbHighSpeed.enable();
  constexpr std::uint8_t kPort = 0;
  constexpr tusb_rhport_init_t kRole{.role = TUSB_ROLE_DEVICE, .speed = TUSB_SPEED_AUTO};
  return tusb_rhport_init(kPort, &kRole);
}

void Stack::poll() {
  constexpr std::uint32_t kDoNotWait = 0;
  constexpr bool kNotInInterrupt = false;
  tud_task_ext(kDoNotWait, kNotInInterrupt);
}

Speed Stack::speed() { return tud_speed_get() == TUSB_SPEED_HIGH ? Speed::High : Speed::Full; }

}  // namespace dseg::usb

using dseg::usb::active;
using dseg::usb::DeviceDescription;
using dseg::usb::Stack;

// The functions TinyUSB calls. It looks for them by name.
extern "C" {

const std::uint8_t* tud_descriptor_device_cb() { return active.description->device.data(); }

const std::uint8_t* tud_descriptor_device_qualifier_cb() {
  return active.description->qualifier.data();
}

const std::uint8_t* tud_descriptor_configuration_cb(std::uint8_t index) {
  // There is one. The library refuses a request for another if it gets nothing here.
  return index == 0 ? active.description->configuration(Stack::speed()).data() : nullptr;
}

const std::uint8_t* tud_descriptor_other_speed_configuration_cb(std::uint8_t index) {
  return index == 0 ? active.description->other_configuration(Stack::speed()).data() : nullptr;
}

const std::uint8_t* tud_descriptor_bos_cb() {
  return active.description->binary_object_store.data();
}

const std::uint16_t* tud_descriptor_string_cb(std::uint8_t index, std::uint16_t /*language*/) {
  return dseg::usb::string_descriptor.make(index);
}

bool tud_vendor_control_xfer_cb(std::uint8_t port, std::uint8_t stage,
                                const tusb_control_request_t* request) {
  constexpr std::uint16_t kDescriptorIndex = 7;
  if (stage != CONTROL_STAGE_SETUP) {
    return true;
  }
  return request->bRequest == DeviceDescription::kMicrosoftRequest &&
         request->wIndex == kDescriptorIndex &&
         dseg::usb::ControlAnswer::send(port, request, active.description->microsoft_os);
}

void tusb_check_failed_cb() { dseg::platform::Cpu::library_check_failed(); }

}  // extern "C"
