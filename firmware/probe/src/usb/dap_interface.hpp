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
/// The USB stack reports events from `Device::poll`, never from an interrupt, so nothing here
/// changes behind the caller's back.
class DapInterface {
 public:
  /// The oldest request that has not been answered, or nothing if there is none or if the last
  /// answer has not left yet.
  [[nodiscard]] std::optional<std::span<const std::uint8_t>> request() const;

  /// Where the answer to that request goes.
  [[nodiscard]] std::span<std::uint8_t> answer_buffer() { return answer_; }

  /// Sends the first `length` bytes of the answer buffer, or nothing if `length` is 0, and drops
  /// the request.
  void answer(std::size_t length);

  // What the USB stack reports.

  /// The host has configured the device: open the endpoints.
  bool opened(std::uint16_t max_packet_size);
  void request_arrived(std::size_t length);
  void answer_sent();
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
  [[nodiscard]] static bool send(std::span<std::uint8_t> data);

  std::array<Slot, kSlots> slots_{};
  /// The oldest waiting request, and how many wait.
  std::size_t first_ = 0;
  std::size_t waiting_ = 0;
  bool listening_ = false;

  alignas(4) Packet answer_{};
  bool answering_ = false;
  /// The answer filled its last packet, so an empty one has to follow for the host to see where
  /// it ends.
  bool needs_empty_packet_ = false;
  std::uint16_t max_packet_size_ = 0;
};

}  // namespace dseg::usb
