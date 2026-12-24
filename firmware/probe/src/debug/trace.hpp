#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>

#include "chip/receive_ring.hpp"
#include "chip/uart.hpp"

namespace dseg::debug {

/// Captures the target's trace output, SWO: bytes at a steady rate, as a UART sends them.
///
/// The line is JTAG's TDO, which is why trace goes with SWD only: during a JTAG session a capture
/// finds nothing of use.
class Trace {
 public:
  /// How many bytes wait here for the host at most. At the fastest rate that is 18 ms' worth, and
  /// nothing reads them while the main loop is busy with a request. The longest takes 10 ms at the
  /// default clock.
  static constexpr std::uint32_t kBufferSize = 8'192;

  /// How the captured bytes reach the host.
  enum class Transport : std::uint8_t {
    None = 0,
    Command = 1,   ///< The host asks for them with `DAP_SWO_Data`.
    Endpoint = 2,  ///< They go out on a USB endpoint of their own.
  };

  Trace() = default;
  ~Trace() { stop(); }
  Trace(const Trace&) = delete;
  Trace& operator=(const Trace&) = delete;

  /// Picks the rate closest to `hz`, for a capture that runs as well, and returns it. Nothing, and
  /// no change, if `hz` is out of range.
  [[nodiscard]] std::optional<std::uint32_t> set_rate(std::uint32_t hz);

  /// Forgets what was captured before and has not been read, and starts anew.
  void start();
  /// Stops capturing. What has been captured stays readable.
  void stop();
  [[nodiscard]] bool running() const { return running_; }
  /// Stops, and forgets what was captured and where it was to go, so that none of it gets to the
  /// next host.
  void reset();

  [[nodiscard]] Transport transport() const { return transport_; }
  void set_transport(Transport transport) { transport_ = transport; }

  /// How many bytes wait to be read.
  [[nodiscard]] std::size_t unread() { return ring_.unread(); }
  /// Moves the oldest of them to `out`, and returns the part of `out` that holds them.
  [[nodiscard]] std::span<std::uint8_t> read(std::span<std::uint8_t> out) {
    return ring_.read(out);
  }

  /// Whether bytes have been lost since the last call, as far as `unread` and `read` have seen.
  [[nodiscard]] bool take_overrun();

 private:
  std::array<std::uint8_t, kBufferSize> captured_{};
  chip::ReceiveRing ring_{chip::kUsart1ReceiveDma, captured_};
  chip::Uart::Rate rate_ = chip::kUsart1Port.closest_rate(1'000'000);
  Transport transport_ = Transport::None;
  bool running_ = false;
};

}  // namespace dseg::debug
