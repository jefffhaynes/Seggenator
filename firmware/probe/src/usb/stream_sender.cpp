#include "usb/stream_sender.hpp"

#include <algorithm>
#include <chrono>

#include "usb/stack.hpp"

namespace dseg::usb {

using chip::CycleClock;

std::span<std::uint8_t> StreamSender::room(std::size_t waiting) {
  constexpr std::chrono::microseconds kPause{500};
  if (busy_ || waiting == 0 || max_packet_size_ == 0) {
    return {};
  }
  if (waiting < data_.size() && CycleClock::now() - sent_at_ < kPause) {
    return {};
  }
  std::size_t length = std::min(waiting, data_.size());
  if (length % max_packet_size_ == 0) {
    --length;
  }
  return std::span{data_}.first(length);
}

void StreamSender::send(std::size_t length) {
  if (length > 0) {
    sent_at_ = CycleClock::now();
    busy_ = Stack::transfer(endpoint_, std::span{data_}.first(length));
  }
}

void StreamSender::opened(std::uint16_t max_packet_size) {
  reset();
  max_packet_size_ = max_packet_size;
}

}  // namespace dseg::usb
