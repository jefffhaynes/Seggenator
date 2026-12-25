#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>

#include "debug/native_protocol.hpp"

namespace dseg::usb {

/// The interface for dseg's own protocol: puts request frames together from USB packets, one frame
/// at a time, and sends the answers.
///
/// A frame ends where its header says, or early with a packet that is not full. Either way it goes
/// to `NativeProtocol`, which refuses one that is not whole.
class NativeInterface {
 public:
  /// The request that has not been answered, or nothing if there is none or if the last answer has
  /// not left yet.
  [[nodiscard]] std::optional<std::span<const std::uint8_t>> request() const;

  /// Where the answer to that request goes.
  [[nodiscard]] std::span<std::uint8_t> answer_buffer() { return answer_; }

  /// Sends the first `length` bytes of the answer buffer, or nothing if `length` is 0, and drops
  /// the request.
  void answer(std::size_t length);

  // What the USB stack reports.

  /// The host has configured the device: open the endpoints.
  [[nodiscard]] bool opened(std::uint16_t max_packet_size);
  void packet_arrived(std::size_t length);
  void answer_sent();
  /// The host has made an endpoint start over: the one for requests, which drops what has arrived
  /// of one, or the one for answers, which drops the one that the host has not read.
  void requests_restarted();
  void answers_restarted();
  /// The bus was reset. Whatever was under way is gone.
  void reset();

 private:
  static constexpr std::size_t kMaxFrame = debug::NativeProtocol::kMaxFrame;

  /// Lets the frame's next packet in.
  void listen();

  /// The USB controller writes here and reads from the answer by itself, and needs the alignment.
  alignas(4) std::array<std::uint8_t, kMaxFrame> frame_{};
  alignas(4) std::array<std::uint8_t, kMaxFrame> answer_{};
  /// Bytes of the frame that have arrived, those for which there was no room included.
  std::size_t arrived_ = 0;
  /// How many of them are the request, once the frame has ended.
  std::optional<std::size_t> request_length_;
  bool listening_ = false;
  std::uint16_t max_packet_size_ = 0;
  bool answering_ = false;
  bool needs_empty_packet_ = false;
};

}  // namespace dseg::usb
