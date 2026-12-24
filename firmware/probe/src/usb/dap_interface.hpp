#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>

#include "debug/dap.hpp"
#include "usb/descriptors.hpp"

namespace dseg::usb {

/// The CMSIS-DAP v2 interface: takes requests from the host, a few ahead of the one being
/// answered, and sends the answers.
///
/// A request or an answer is never larger than one packet of the bus: 512 bytes at high speed
/// and 64 at full speed. USB marks the end of a transfer with a packet that is not full, and
/// hosts leave that out after a request that fills its last packet. Such a request would stay
/// unanswered if the probe were still waiting for more.
///
/// The USB stack reports events from `Device::poll`, never from an interrupt, so nothing here
/// changes behind the caller's back.
class DapInterface {
 public:
  /// The oldest request that has not been answered, or nothing if there is none or if the last
  /// answer has not left yet.
  [[nodiscard]] std::optional<std::span<const std::uint8_t>> request() const;

  /// Where the answer to that request goes: as much room as the bus has in a packet.
  [[nodiscard]] std::span<std::uint8_t> answer_buffer() {
    return std::span{answer_}.first(packet_size_);
  }

  /// Sends the first `length` bytes of the answer buffer, or nothing if `length` is 0, and drops
  /// the request.
  void answer(std::size_t length);

  // What the USB stack reports.

  /// The host has configured the device: open the endpoints.
  [[nodiscard]] bool opened(std::uint16_t max_packet_size);
  void request_arrived(std::size_t length);
  void answer_sent();
  /// The host has made an endpoint start over: the one for requests, which drops those that have
  /// not been answered, or the one for answers, which drops the one that the host has not read.
  void requests_restarted();
  void answers_restarted() { answering_ = false; }
  /// The bus was reset. Whatever was under way is gone.
  void reset();

 private:
  /// As many as the host may send before it reads an answer. With fewer, a host that sends them
  /// all first would wait for room while the probe waits for it to read.
  static constexpr std::size_t kSlots = debug::Dap::kPacketCount;

  using Packet = std::array<std::uint8_t, debug::Dap::kPacketSize>;

  struct Slot {
    /// The USB controller writes here by itself, and needs the alignment.
    alignas(4) Packet packet{};
    std::size_t length = 0;
  };

  /// Lets the next request in if there is room for it.
  void listen();

  std::array<Slot, kSlots> slots_{};
  /// The oldest waiting request, and how many wait.
  std::size_t first_ = 0;
  std::size_t waiting_ = 0;
  bool listening_ = false;

  alignas(4) Packet answer_{};
  bool answering_ = false;
  std::size_t packet_size_ = 0;
};

}  // namespace dseg::usb
