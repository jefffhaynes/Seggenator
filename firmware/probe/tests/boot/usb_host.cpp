#include "boot/usb_host.hpp"

#include <algorithm>
#include <array>
#include <string>
#include <utility>

#include "simulator/failure.hpp"

#include <device/dcd.h>
#include <tusb.h>

namespace dseg::simulator {
namespace {

constexpr std::uint8_t kPort = 0;
constexpr std::uint8_t kControlIn = 0x80;
constexpr std::uint8_t kControlOut = 0x00;

/// A transfer on the control endpoint that the device is ready for.
struct Transfer {
  std::uint8_t endpoint;
  std::span<std::uint8_t> buffer;
};

/// The device's controller, which TinyUSB drives through functions without a context.
class Controller {
 public:
  static inline std::optional<Transfer> ready;
  static inline bool stalled = false;
  static inline bool started = false;
};

}  // namespace

UsbHost::UsbHost(std::function<void()> run_device) : run_device_{std::move(run_device)} {
  Controller::ready.reset();
  Controller::stalled = false;
}

UsbHost::~UsbHost() {
  // The library keeps its state in static variables. This is the device being switched off.
  tud_deinit(kPort);
}

void UsbHost::reset_bus() {
  if (!Controller::started) {
    throw Failure{"the device is not connected to the bus"};
  }
  Controller::ready.reset();
  Controller::stalled = false;
  dcd_event_bus_reset(kPort, TUSB_SPEED_HIGH, true);
  run_device_();
}

bool UsbHost::configure() {
  return write({.type = 0x00, .request = TUSB_REQ_SET_ADDRESS, .value = 5, .index = 0}) &&
         write({.type = 0x00, .request = TUSB_REQ_SET_CONFIGURATION, .value = 1, .index = 0});
}

std::optional<std::vector<std::uint8_t>> UsbHost::read(const Request& request,
                                                       std::uint16_t length) {
  std::vector<std::uint8_t> data;
  if (!transfer(request, length, {}, data)) {
    return std::nullopt;
  }
  return data;
}

bool UsbHost::write(const Request& request, std::span<const std::uint8_t> data) {
  std::vector<std::uint8_t> nothing;
  return transfer(request, static_cast<std::uint16_t>(data.size()), data, nothing);
}

std::optional<std::vector<std::uint8_t>> UsbHost::descriptor(std::uint8_t type,
                                                             std::uint8_t index) {
  constexpr std::uint16_t kPlenty = 1024;
  return read({.type = 0x80,
               .request = TUSB_REQ_GET_DESCRIPTOR,
               .value = static_cast<std::uint16_t>((type << 8) | index),
               .index = 0},
              kPlenty);
}

std::string UsbHost::string(std::uint8_t index) {
  const auto units = descriptor(TUSB_DESC_STRING, index).value();
  std::string text;
  for (std::size_t offset = 2; offset < units.size(); offset += 2) {
    text.push_back(static_cast<char>(units[offset]));
  }
  return text;
}

bool UsbHost::transfer(const Request& request, std::uint16_t length,
                       std::span<const std::uint8_t> out, std::vector<std::uint8_t>& in) {
  const std::array setup{
      request.type,
      request.request,
      static_cast<std::uint8_t>(request.value),
      static_cast<std::uint8_t>(request.value >> 8),
      static_cast<std::uint8_t>(request.index),
      static_cast<std::uint8_t>(request.index >> 8),
      static_cast<std::uint8_t>(length),
      static_cast<std::uint8_t>(length >> 8),
  };
  const bool reading = (request.type & kControlIn) != 0 && length > 0;
  const std::uint8_t data_endpoint = reading ? kControlIn : kControlOut;
  const std::uint8_t status_endpoint = reading ? kControlOut : kControlIn;

  Controller::ready.reset();
  Controller::stalled = false;
  dcd_event_setup_received(kPort, setup.data(), true);

  constexpr unsigned kPatience = 1'000;
  for (unsigned pass = 0; pass < kPatience; ++pass) {
    run_device_();
    if (Controller::stalled) {
      return false;
    }
    const auto ready = std::exchange(Controller::ready, std::nullopt);
    if (!ready) {
      continue;
    }
    if (ready->endpoint == status_endpoint) {
      if (!ready->buffer.empty() || !out.empty()) {
        throw Failure{"the device ended a control transfer early"};
      }
      dcd_event_xfer_complete(kPort, ready->endpoint, 0, XFER_RESULT_SUCCESS, true);
      // What the device does once a transfer is over happens here.
      run_device_();
      return true;
    }
    if (ready->endpoint != data_endpoint) {
      throw Failure{"the device used an endpoint that it does not have"};
    }
    std::size_t moved = ready->buffer.size();
    if (reading) {
      in.insert(in.end(), ready->buffer.begin(), ready->buffer.end());
    } else {
      moved = std::min(moved, out.size());
      std::ranges::copy(out.first(moved), ready->buffer.begin());
      out = out.subspan(moved);
    }
    dcd_event_xfer_complete(kPort, ready->endpoint, static_cast<std::uint32_t>(moved),
                            XFER_RESULT_SUCCESS, true);
  }
  throw Failure{"the device left a control transfer hanging"};
}

}  // namespace dseg::simulator

using dseg::simulator::Controller;

// The controller's driver, as TinyUSB looks for it.
extern "C" {

bool dcd_init(std::uint8_t /*rhport*/, const tusb_rhport_init_t* /*role*/) {
  Controller::started = true;
  return true;
}

bool dcd_deinit(std::uint8_t /*rhport*/) {
  Controller::started = false;
  return true;
}

void dcd_int_handler(std::uint8_t /*rhport*/) {}
void dcd_int_enable(std::uint8_t /*rhport*/) {}
void dcd_int_disable(std::uint8_t /*rhport*/) {}
void dcd_remote_wakeup(std::uint8_t /*rhport*/) {}
void dcd_sof_enable(std::uint8_t /*rhport*/, bool /*on*/) {}
void dcd_edpt_close_all(std::uint8_t /*rhport*/) {}
void dcd_edpt_close(std::uint8_t /*rhport*/, std::uint8_t /*ep_addr*/) {}

void dcd_set_address(std::uint8_t rhport, std::uint8_t /*address*/) {
  // The driver has to send the status stage by itself.
  dcd_edpt_xfer(rhport, dseg::simulator::kControlIn, nullptr, 0, false);
}

bool dcd_edpt_open(std::uint8_t /*rhport*/, const tusb_desc_endpoint_t* /*desc_ep*/) {
  return true;
}

bool dcd_edpt_xfer(std::uint8_t /*rhport*/, std::uint8_t ep_addr, std::uint8_t* buffer,
                   std::uint16_t total_bytes, bool /*is_isr*/) {
  Controller::ready = {.endpoint = ep_addr, .buffer = std::span{buffer, total_bytes}};
  return true;
}

void dcd_edpt_stall(std::uint8_t /*rhport*/, std::uint8_t /*ep_addr*/) {
  Controller::stalled = true;
}

void dcd_edpt_clear_stall(std::uint8_t /*rhport*/, std::uint8_t /*ep_addr*/) {}

bool dcd_edpt_iso_alloc(std::uint8_t /*rhport*/, std::uint8_t /*ep_addr*/, std::uint16_t /*size*/) {
  return false;
}

bool dcd_edpt_iso_activate(std::uint8_t /*rhport*/, const tusb_desc_endpoint_t* /*desc_ep*/) {
  return false;
}

/// The library's own way to wait refers to this. The bootloader replaces it with one that doesn't.
std::uint32_t tusb_time_millis_api() {
  throw dseg::simulator::Failure{"the library measured time by itself"};
}

}  // extern "C"
