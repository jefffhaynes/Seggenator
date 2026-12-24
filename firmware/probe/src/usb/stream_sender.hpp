#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <span>

#include "chip/time.hpp"
#include "usb/descriptors.hpp"

namespace dseg::usb {

/// An endpoint for bytes that arrive at their own pace, without a beginning or an end.
///
/// Every transfer ends with a packet that is not full. A host that has asked for more than that
/// gets what there is at once, instead of waiting for its buffer to fill.
class StreamSender {
 public:
  explicit constexpr StreamSender(Endpoint endpoint) : endpoint_{endpoint} {}

  /// Where the next bytes go, when `waiting` bytes could be sent. Empty while the last transfer is
  /// under way, and for a moment after it if there is little to send: every transfer costs the
  /// host about the same work, however short it is.
  [[nodiscard]] std::span<std::uint8_t> room(std::size_t waiting);

  /// Sends the first `length` bytes of what `room` returned.
  void send(std::size_t length);

  // What the USB stack reports.

  void opened(std::uint16_t max_packet_size);
  void sent() { busy_ = false; }
  /// The bus was reset. The endpoint is closed, and whatever was under way is gone.
  void reset() {
    max_packet_size_ = 0;
    busy_ = false;
  }

 private:
  /// The USB controller reads from here by itself, and needs the alignment.
  alignas(4) std::array<std::uint8_t, 512> data_{};
  Endpoint endpoint_;
  /// 0 while the endpoint is closed.
  std::uint16_t max_packet_size_ = 0;
  bool busy_ = false;
  chip::CycleClock::time_point sent_at_;
};

}  // namespace dseg::usb
