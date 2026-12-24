#include "app/application.hpp"

#include <chrono>

#include "board/board.hpp"
#include "chip/failed_starts.hpp"
#include "chip/handoff.hpp"
#include "chip/time.hpp"
#include "chip/watchdog.hpp"

namespace dseg::app {

using chip::FaultKind;
using chip::FaultLog;
using chip::Watchdog;

Application::Application(const chip::UniqueId& unique_id, const chip::StartReport& start_report)
    : unique_id_{unique_id},
      dap_{dap_session_, trace_, target_supply_, status_led_, unique_id_.text(), start_report},
      native_{native_session_, target_supply_},
      usb_{unique_id_.text()} {}

void Application::run() {
  start();
  while (true) {
    step();
  }
}

void Application::start() {
  if (!usb_.start()) {
    FaultLog::record_and_restart({.kind = FaultKind::Usb, .address = 0, .detail = 0});
  }
  probation_ = chip::Deadline{chip::FailedStarts::kProbation};
}

void Application::step() {
  Watchdog::feed();
  if (probation_ && probation_->expired()) {
    probation_.reset();
    chip::BackupMemory memory;
    chip::FailedStarts::clear(memory);
  }
  usb_.poll();
  if (!usb_.in_use()) {
    // Nobody is left to end the session, so let go of the target. Its power stays as it is: a
    // target that runs from the probe should not restart because the host did.
    release_target();
    trace_.reset();
    status_led_.set(false);
  }
  serve_dap();
  serve_native();
  forward_trace();
  bridge_serial_port();
  if (bootloader_requested_ || usb_.detach_requested()) {
    enter_bootloader();
  }
}

void Application::release_target() {
  dap_session_.disconnect();
  native_session_.disconnect();
}

void Application::serve_dap() {
  usb::DapInterface& interface = usb_.dap();
  if (const auto request = interface.request()) {
    const auto reply = dap_.handle(*request, interface.answer_buffer());
    interface.answer(reply.length);
    bootloader_requested_ = bootloader_requested_ || reply.enter_bootloader;
  }
}

void Application::serve_native() {
  usb::NativeInterface& interface = usb_.native();
  if (const auto request = interface.request()) {
    interface.answer(native_.handle(*request, interface.answer_buffer()));
  }
}

void Application::forward_trace() {
  if (trace_.transport() == debug::Trace::Transport::Endpoint) {
    usb::StreamSender& sender = usb_.trace();
    sender.send(trace_.read(sender.room(trace_.unread())).size());
  }
}

void Application::bridge_serial_port() {
  usb::SerialInterface& interface = usb_.serial();
  usb::StreamSender& sender = interface.sender();
  sender.send(serial_port_.read(sender.room(serial_port_.unread())).size());

  if (serial_port_.sending()) {
    return;
  }
  if (const auto format = interface.take_format()) {
    serial_port_.set_format(*format);
  }
  if (const auto data = interface.received(); !data.empty()) {
    // Outside an SWD session the line to the target is not the port's to drive, so what the host
    // sends then is lost.
    if (cable_.wire() == debug::Wire::Swd) {
      serial_port_.send(data);
    }
    interface.take_next();
  }
}

void Application::enter_bootloader() {
  // Give the answer to the request time to reach the host.
  const chip::Deadline sent{std::chrono::milliseconds{20}};
  while (!sent.expired()) {
    usb_.poll();
  }
  release_target();
  chip::Handoff::enter_bootloader();
}

}  // namespace dseg::app
