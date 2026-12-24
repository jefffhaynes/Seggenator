#include "usb/device.hpp"

#include "usb/endpoints.hpp"

namespace dseg::usb {

bool Device::opened(Interface first, Speed speed) {
  configured_ = true;
  suspended_ = false;
  const std::uint16_t packet_size = Descriptors::bulk_packet_size(speed);
  switch (first) {
    case Interface::CmsisDap:
      trace_.opened(packet_size);
      return dap_.opened(packet_size);
    case Interface::Native:
      return native_.opened(packet_size);
    case Interface::SerialControl:
      return serial_.opened(packet_size);
    default:
      return false;
  }
}

void Device::transfer_done(Endpoint endpoint, std::size_t length) {
  // Data moves only while the host is awake. This makes up for a wake-up that went unnoticed.
  suspended_ = false;
  switch (endpoint) {
    case Endpoint::DapRequest:
      dap_.request_arrived(length);
      break;
    case Endpoint::DapAnswer:
      dap_.answer_sent();
      break;
    case Endpoint::DapTrace:
      trace_.sent();
      break;
    case Endpoint::NativeRequest:
      native_.packet_arrived(length);
      break;
    case Endpoint::NativeAnswer:
      native_.answer_sent();
      break;
    case Endpoint::SerialFromHost:
      serial_.data_arrived(length);
      break;
    case Endpoint::SerialToHost:
      serial_.sender().sent();
      break;
    case Endpoint::SerialNotification:
      break;
  }
}

void Device::restart(Endpoint endpoint) {
  Endpoints::restart(endpoint);
  switch (endpoint) {
    case Endpoint::DapRequest:
      dap_.requests_restarted();
      break;
    case Endpoint::DapAnswer:
      dap_.answers_restarted();
      break;
    case Endpoint::DapTrace:
      trace_.restarted();
      break;
    case Endpoint::NativeRequest:
      native_.requests_restarted();
      break;
    case Endpoint::NativeAnswer:
      native_.answers_restarted();
      break;
    case Endpoint::SerialFromHost:
      serial_.receiver_restarted();
      break;
    case Endpoint::SerialToHost:
      serial_.sender().restarted();
      break;
    case Endpoint::SerialNotification:
      break;
  }
}

void Device::restart(Interface interface) {
  switch (interface) {
    case Interface::CmsisDap:
      restart(Endpoint::DapRequest);
      restart(Endpoint::DapAnswer);
      restart(Endpoint::DapTrace);
      break;
    case Interface::Native:
      restart(Endpoint::NativeRequest);
      restart(Endpoint::NativeAnswer);
      break;
    case Interface::SerialControl:
      restart(Endpoint::SerialNotification);
      break;
    case Interface::SerialData:
      restart(Endpoint::SerialFromHost);
      restart(Endpoint::SerialToHost);
      break;
    case Interface::DfuRuntime:
    case Interface::Count:
      break;
  }
}

void Device::reset() {
  configured_ = false;
  suspended_ = false;
  dap_.reset();
  trace_.reset();
  native_.reset();
  serial_.reset();
}

}  // namespace dseg::usb
