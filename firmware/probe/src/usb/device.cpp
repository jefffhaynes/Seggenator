#include "usb/device.hpp"

namespace dseg::usb {

bool Device::opened(Interface first, Speed speed) {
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

void Device::reset() {
  dap_.reset();
  trace_.reset();
  native_.reset();
  serial_.reset();
}

}  // namespace dseg::usb
