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

Application::Application(const chip::StartReport& start_report)
    : dap_{session_, unique_id_.text(), start_report}, usb_{unique_id_.text()} {}

void Application::run() {
  if (!usb_.start()) {
    FaultLog::record_and_restart({.kind = FaultKind::Usb, .address = 0, .detail = 0});
  }
  const chip::Deadline probation{chip::FailedStarts::kProbation};
  bool on_probation = true;
  while (true) {
    Watchdog::feed();
    if (on_probation && probation.expired()) {
      on_probation = false;
      chip::FailedStarts::clear();
    }
    usb_.poll();
    if (!usb_.configured()) {
      // Nobody is left to end the session, so let go of the target.
      session_.disconnect();
      board::TargetReset::set_asserted(false);
    }
    serve_dap();
    if (bootloader_requested_ || usb_.detach_requested()) {
      enter_bootloader();
    }
  }
}

void Application::serve_dap() {
  usb::DapInterface& interface = usb_.dap();
  if (const auto request = interface.request()) {
    const auto reply = dap_.handle(*request, interface.answer_buffer());
    interface.answer(reply.length);
    bootloader_requested_ = bootloader_requested_ || reply.enter_bootloader;
  }
}

void Application::enter_bootloader() {
  // Give the answer to the request time to reach the host.
  const chip::Deadline sent{std::chrono::milliseconds{20}};
  while (!sent.expired()) {
    usb_.poll();
  }
  session_.disconnect();
  chip::Handoff::enter_bootloader();
}

}  // namespace dseg::app
