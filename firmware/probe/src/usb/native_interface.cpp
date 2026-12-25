#include "usb/native_interface.hpp"

#include <algorithm>
#include <utility>

#include "core/packet.hpp"
#include "usb/endpoints.hpp"

namespace dseg::usb {

using debug::NativeProtocol;

std::optional<std::span<const std::uint8_t>> NativeInterface::request() const {
  if (!request_length_ || answering_) {
    return std::nullopt;
  }
  return std::span{frame_}.first(*request_length_);
}

void NativeInterface::answer(std::size_t length) {
  request_length_.reset();
  arrived_ = 0;
  listen();
  if (length > 0) {
    // The host asks for as much as the largest answer, so a shorter one that fills its last packet
    // needs an empty one after it to show where it ends.
    needs_empty_packet_ = length < kMaxFrame && length % max_packet_size_ == 0;
    answering_ = Endpoints::transfer(Endpoint::NativeAnswer, std::span{answer_}.first(length));
  }
}

bool NativeInterface::opened(std::uint16_t max_packet_size) {
  max_packet_size_ = max_packet_size;
  answers_restarted();
  requests_restarted();
  return listening_;
}

void NativeInterface::packet_arrived(std::size_t length) {
  listening_ = false;
  arrived_ += length;
  const std::size_t stored = std::min(arrived_, kMaxFrame);
  const std::size_t announced = NativeProtocol::frame_length(std::span{frame_}.first(stored));
  if (announced > 0 && arrived_ >= announced) {
    request_length_ = std::min(stored, announced);
  } else if (length < max_packet_size_) {
    request_length_ = stored;
  }
  listen();
}

void NativeInterface::answer_sent() {
  answering_ = false;
  if (std::exchange(needs_empty_packet_, false)) {
    answering_ = Endpoints::transfer(Endpoint::NativeAnswer, {});
  }
}

void NativeInterface::requests_restarted() {
  arrived_ = 0;
  request_length_.reset();
  listening_ = false;
  listen();
}

void NativeInterface::answers_restarted() {
  answering_ = false;
  needs_empty_packet_ = false;
}

void NativeInterface::reset() {
  arrived_ = 0;
  request_length_.reset();
  listening_ = false;
  answers_restarted();
}

void NativeInterface::listen() {
  if (listening_ || request_length_) {
    return;
  }
  // The end of a frame that is too long lands on top of what came before it. The header stays, so
  // that the refusal can name the request.
  static_assert(kMaxFrame % core::kLargestPacket == 0,
                "full packets have to fill the buffer without a gap");
  const std::size_t offset = std::min(arrived_, kMaxFrame - max_packet_size_);
  listening_ = Endpoints::transfer(Endpoint::NativeRequest,
                                   std::span{frame_}.subspan(offset, max_packet_size_));
}

}  // namespace dseg::usb
