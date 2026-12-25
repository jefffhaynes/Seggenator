#include "simulator/usb_controller.hpp"

#include <algorithm>
#include <format>

#include "simulator/failure.hpp"

#include <device/dcd.h>
#include <tusb.h>

namespace dseg::simulator {
namespace {

constexpr std::uint8_t kPort = 0;
/// Every event comes from the controller's interrupt.
constexpr bool kInInterrupt = true;

constinit std::mutex in_use;
constinit UsbController* current_controller = nullptr;
constinit thread_local bool this_thread_has_one = false;

}  // namespace

UsbController::UsbController(const ClockModel& clocks) : clocks_{clocks} {
  if (this_thread_has_one) {
    throw Failure{"the test uses two USB controllers, but TinyUSB can only drive one"};
  }
  only_one_ = std::unique_lock{in_use};
  this_thread_has_one = true;
  current_controller = this;
}

UsbController::~UsbController() {
  // The chip loses its power, and TinyUSB forgets what it knew.
  tud_deinit(kPort);
  current_controller = nullptr;
  this_thread_has_one = false;
}

UsbController& UsbController::current() {
  if (current_controller == nullptr) {
    throw Failure{"the firmware used USB, but the test has no host"};
  }
  return *current_controller;
}

void UsbController::begin_reset() {
  close_all();
  open_control_endpoint();
  dcd_event_bus_signal(kPort, DCD_EVENT_BUS_RESET_START, kInInterrupt);
}

void UsbController::end_reset(usb::Speed speed) {
  dcd_event_bus_reset(kPort, speed == usb::Speed::High ? TUSB_SPEED_HIGH : TUSB_SPEED_FULL,
                      kInInterrupt);
}

void UsbController::suspend() { dcd_event_bus_signal(kPort, DCD_EVENT_SUSPEND, kInInterrupt); }

void UsbController::resume() { dcd_event_bus_signal(kPort, DCD_EVENT_RESUME, kInInterrupt); }

auto UsbController::readiness(std::uint8_t address) const -> Reply {
  const Endpoint& end = endpoint(address);
  if (end.stalled) {
    return Reply::Stall;
  }
  return end.packet_size > 0 && end.transfer ? Reply::Ack : Reply::NotNow;
}

void UsbController::set_up(const SetupPacket& packet) {
  // It ends whatever the last control transfer left behind.
  open_control_endpoint();
  dcd_event_setup_received(kPort, packet.data(), kInInterrupt);
}

auto UsbController::give(std::uint8_t address, std::span<const std::uint8_t> packet, bool second)
    -> Reply {
  const Reply reply = readiness(address);
  if (reply != Reply::Ack) {
    return reply;
  }
  Endpoint& end = endpoint(address);
  count_packet(address, end, second);
  const auto room = end.transfer->buffer.subspan(end.transfer->done);
  if (packet.size() > room.size()) {
    throw Failure{std::format("a packet of {} bytes for endpoint {:#04x} had room for {}",
                              packet.size(), address, room.size())};
  }
  std::ranges::copy(packet, room.begin());
  move_on(address, end, packet.size());
  return Reply::Ack;
}

auto UsbController::take(std::uint8_t address, Bytes& packet, bool second) -> Reply {
  const Reply reply = readiness(address);
  if (reply != Reply::Ack) {
    return reply;
  }
  Endpoint& end = endpoint(address);
  count_packet(address, end, second);
  const auto rest = end.transfer->buffer.subspan(end.transfer->done);
  const auto data = rest.first(std::min(rest.size(), end.packet_size));
  packet.insert(packet.end(), data.begin(), data.end());
  move_on(address, end, data.size());
  return Reply::Ack;
}

void UsbController::connect() {
  clocks_.require_usb();
  connected_ = true;
}

void UsbController::disconnect() {
  connected_ = false;
  close_all();
}

void UsbController::open(std::uint8_t address, std::size_t packet_size) {
  Endpoint opened;
  opened.packet_size = packet_size;
  endpoint(address) = opened;
}

void UsbController::close(std::uint8_t address) { endpoint(address) = {}; }

void UsbController::close_all() {
  // The control endpoint stays.
  std::ranges::fill(std::span{out_}.subspan(1), Endpoint{});
  std::ranges::fill(std::span{in_}.subspan(1), Endpoint{});
}

void UsbController::start_transfer(std::uint8_t address, std::span<std::uint8_t> buffer) {
  Endpoint& end = endpoint(address);
  if (end.packet_size == 0) {
    throw Failure{std::format("endpoint {:#04x} was given a transfer while closed", address)};
  }
  if (end.stalled) {
    throw Failure{
        std::format("endpoint {:#04x} was given a transfer, which ends its halt", address)};
  }
  if (end.transfer) {
    throw Failure{std::format("endpoint {:#04x} was given a second transfer", address)};
  }
  end.transfer = {.buffer = buffer};
  ++changes_;
}

void UsbController::stall(std::uint8_t address) {
  Endpoint& end = endpoint(address);
  end.stalled = true;
  end.transfer.reset();
  ++changes_;
}

void UsbController::clear_stall(std::uint8_t address) {
  Endpoint& end = endpoint(address);
  end.stalled = false;
  end.second = false;
  ++changes_;
}

auto UsbController::endpoint(std::uint8_t address) -> Endpoint& {
  return (to_host(address) ? in_ : out_).at(number(address));
}

auto UsbController::endpoint(std::uint8_t address) const -> const Endpoint& {
  return (to_host(address) ? in_ : out_).at(number(address));
}

void UsbController::open_control_endpoint() {
  open(0x00, kControlPacket);
  open(0x80, kControlPacket);
}

void UsbController::count_packet(std::uint8_t address, Endpoint& endpoint, bool second) {
  if (number(address) == 0) {
    // Every stage of a control transfer has its own rule for this, which the driver follows.
    return;
  }
  if (endpoint.second != second) {
    throw Failure{std::format("a packet on endpoint {:#04x} was taken for a repetition", address)};
  }
  endpoint.second = !endpoint.second;
}

void UsbController::move_on(std::uint8_t address, Endpoint& endpoint, std::size_t length) {
  Transfer& transfer = *endpoint.transfer;
  transfer.done += length;
  if (length == endpoint.packet_size && transfer.done < transfer.buffer.size()) {
    return;
  }
  const auto done = static_cast<std::uint32_t>(transfer.done);
  endpoint.transfer.reset();
  dcd_event_xfer_complete(kPort, address, done, XFER_RESULT_SUCCESS, kInInterrupt);
}

}  // namespace dseg::simulator

using dseg::simulator::UsbController;

// The controller's driver, as TinyUSB looks for it.
extern "C" {

bool dcd_init(std::uint8_t /*rhport*/, const tusb_rhport_init_t* /*role*/) {
  UsbController::current().connect();
  return true;
}

bool dcd_deinit(std::uint8_t /*rhport*/) { return true; }

void dcd_int_handler(std::uint8_t /*rhport*/) {}
void dcd_int_enable(std::uint8_t /*rhport*/) { UsbController::current().set_interrupt(true); }
void dcd_int_disable(std::uint8_t /*rhport*/) { UsbController::current().set_interrupt(false); }
void dcd_connect(std::uint8_t /*rhport*/) { UsbController::current().connect(); }
void dcd_disconnect(std::uint8_t /*rhport*/) { UsbController::current().disconnect(); }
void dcd_remote_wakeup(std::uint8_t /*rhport*/) {}
void dcd_sof_enable(std::uint8_t /*rhport*/, bool /*on*/) {}
void dcd_edpt_close_all(std::uint8_t /*rhport*/) { UsbController::current().close_all(); }
void dcd_edpt_close(std::uint8_t /*rhport*/, std::uint8_t ep_addr) {
  UsbController::current().close(ep_addr);
}

void dcd_set_address(std::uint8_t rhport, std::uint8_t /*address*/) {
  // The driver has to send the status stage by itself.
  dcd_edpt_xfer(rhport, TUSB_DIR_IN_MASK, nullptr, 0, false);
}

bool dcd_edpt_open(std::uint8_t /*rhport*/, const tusb_desc_endpoint_t* desc_ep) {
  UsbController::current().open(desc_ep->bEndpointAddress, tu_edpt_packet_size(desc_ep));
  return true;
}

bool dcd_edpt_xfer(std::uint8_t /*rhport*/, std::uint8_t ep_addr, std::uint8_t* buffer,
                   std::uint16_t total_bytes, bool /*is_isr*/) {
  UsbController::current().start_transfer(ep_addr, std::span{buffer, total_bytes});
  return true;
}

void dcd_edpt_stall(std::uint8_t /*rhport*/, std::uint8_t ep_addr) {
  UsbController::current().stall(ep_addr);
}

void dcd_edpt_clear_stall(std::uint8_t /*rhport*/, std::uint8_t ep_addr) {
  UsbController::current().clear_stall(ep_addr);
}

bool dcd_edpt_iso_alloc(std::uint8_t /*rhport*/, std::uint8_t /*ep_addr*/, std::uint16_t /*size*/) {
  return false;
}

bool dcd_edpt_iso_activate(std::uint8_t /*rhport*/, const tusb_desc_endpoint_t* /*desc_ep*/) {
  return false;
}

/// The library's own way to wait refers to this. The firmware replaces it with one that doesn't.
std::uint32_t tusb_time_millis_api() {
  throw dseg::simulator::Failure{"the library measured time by itself"};
}

}  // extern "C"
