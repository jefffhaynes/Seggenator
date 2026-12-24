#include "usb/dap_interface.hpp"

#include <utility>

#include "usb/stack.hpp"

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
    // A full-size answer needs no end marker: the host never expects more than that.
    needs_empty_packet_ = length < answer_.size() && length % max_packet_size_ == 0;
    answering_ = send(std::span{answer_}.first(length));
  }
}

bool DapInterface::opened(std::uint16_t max_packet_size) {
  reset();
  max_packet_size_ = max_packet_size;
  listen();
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

void DapInterface::answer_sent() {
  answering_ = false;
  if (needs_empty_packet_) {
    needs_empty_packet_ = false;
    answering_ = send({});
  }
}

void DapInterface::reset() {
  first_ = 0;
  waiting_ = 0;
  listening_ = false;
  answering_ = false;
  needs_empty_packet_ = false;
}

void DapInterface::listen() {
  if (!listening_ && waiting_ < kSlots) {
    Slot& slot = slots_[(first_ + waiting_) % kSlots];
    listening_ = Stack::transfer(Endpoint::DapRequest, slot.packet);
  }
}

bool DapInterface::send(std::span<std::uint8_t> data) {
  return Stack::transfer(Endpoint::DapAnswer, data);
}

}  // namespace dseg::usb
