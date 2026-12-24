#include "usb/dap_interface.hpp"

#include <algorithm>

#include "usb/endpoints.hpp"

namespace dseg::usb {

std::optional<std::span<const std::uint8_t>> DapInterface::request() const {
  if (waiting_ == 0 || answering_) {
    return std::nullopt;
  }
  const Slot& slot = slots_[first_];
  return std::span{slot.packet}.first(slot.length);
}

void DapInterface::answer(std::size_t length) {
  first_ = (first_ + 1) % kSlots;
  --waiting_;
  listen();
  if (length > 0) {
    // No empty packet has to follow a full one: the host doesn't expect more than that.
    answering_ = Endpoints::transfer(Endpoint::DapAnswer, answer_buffer().first(length));
  }
}

bool DapInterface::opened(std::uint16_t max_packet_size) {
  packet_size_ = std::min<std::size_t>(max_packet_size, answer_.size());
  answers_restarted();
  requests_restarted();
  return listening_;
}

void DapInterface::request_arrived(std::size_t length) {
  listening_ = false;
  if (length > 0) {
    slots_[(first_ + waiting_) % kSlots].length = length;
    ++waiting_;
  }
  listen();
}

void DapInterface::answer_sent() { answering_ = false; }

void DapInterface::requests_restarted() {
  first_ = 0;
  waiting_ = 0;
  listening_ = false;
  listen();
}

void DapInterface::reset() {
  first_ = 0;
  waiting_ = 0;
  listening_ = false;
  answering_ = false;
}

void DapInterface::listen() {
  if (!listening_ && waiting_ < kSlots) {
    Slot& slot = slots_[(first_ + waiting_) % kSlots];
    listening_ =
        Endpoints::transfer(Endpoint::DapRequest, std::span{slot.packet}.first(packet_size_));
  }
}

}  // namespace dseg::usb
