#pragma once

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
  /// `storage` holds a transfer while it is under way, and has to outlive this object. The USB
  /// controller reads from there by itself, and needs it aligned to 4 bytes.
  ///
  /// There is one transfer for each pass of the main loop, so its size and the longest pass limit
  /// the rate.
  constexpr StreamSender(Endpoint endpoint, std::span<std::uint8_t> storage)
      : storage_{storage}, endpoint_{endpoint} {}

  /// Where the next bytes go, when `waiting` bytes could be sent. Empty while the last transfer is
  /// under way, and for a moment after it if there is little to send: every transfer costs the
  /// host about the same work, however short it is.
  [[nodiscard]] std::span<std::uint8_t> room(std::size_t waiting);

  /// Sends the first `length` bytes of what `room` returned.
  void send(std::size_t length);

  // What the USB stack reports.

  void opened(std::uint16_t max_packet_size);
  void sent() { busy_ = false; }
  /// The host has made the endpoint start over. What was under way is gone.
  void restarted() { busy_ = false; }
  /// The bus was reset. The endpoint is closed, and whatever was under way is gone.
  void reset() {
    max_packet_size_ = 0;
    busy_ = false;
  }

 private:
  std::span<std::uint8_t> storage_;
  Endpoint endpoint_;
  /// 0 while the endpoint is closed.
  std::uint16_t max_packet_size_ = 0;
  bool busy_ = false;
  chip::CycleClock::time_point sent_at_;
};

}  // namespace dseg::usb
