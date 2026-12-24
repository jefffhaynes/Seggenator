/// The vocabulary of debug register transfers, shared by the wires, the session and the host
/// protocols. The encodings are CMSIS-DAP's.

#pragma once

#include <cstdint>

namespace dseg::debug {

/// How a register access ended.
enum class Ack : std::uint8_t {
  Ok = 1,
  Wait = 2,         ///< The target asked to be asked again, and retries ran out.
  Fault = 4,        ///< The target reported an error.
  NoResponse = 7,   ///< No valid acknowledge: no target, the wrong wire, or no session.
  ParityError = 8,  ///< The data read failed its parity check.
  Mismatch = 16,    ///< A read that waits for a value never saw it.
};

/// Which register to access, and how.
class Request {
 public:
  explicit constexpr Request(std::uint8_t bits) : bits_{bits} {}

  /// A read of the debug port's RDBUFF: the result of the last posted read, with no side effect.
  [[nodiscard]] static constexpr Request read_buffer() {
    return Request{kRead | kAddress3 | kAddress2};
  }
  /// A write to the debug port's ABORT.
  [[nodiscard]] static constexpr Request write_abort() { return Request{0}; }

  [[nodiscard]] constexpr bool access_port() const { return (bits_ & kAccessPort) != 0; }
  [[nodiscard]] constexpr bool read() const { return (bits_ & kRead) != 0; }
  /// A read whose value only comes with the next access.
  [[nodiscard]] constexpr bool posted() const { return read() && access_port(); }
  /// Repeat the read until the masked value equals the operation's data.
  [[nodiscard]] constexpr bool waits_for_value() const {
    return read() && (bits_ & kMatchValue) != 0;
  }
  /// Not an access at all: the operation's data becomes the mask for `waits_for_value`.
  [[nodiscard]] constexpr bool sets_match_mask() const { return (bits_ & kMatchMask) != 0; }
  /// Whether the operation comes with a word of data in the host's packet.
  [[nodiscard]] constexpr bool has_data() const {
    return !read() || (bits_ & (kMatchValue | kMatchMask)) != 0;
  }
  /// The four bits that go out on the wire: APnDP, RnW, A2, A3, lowest first.
  [[nodiscard]] constexpr std::uint8_t wire_bits() const { return bits_ & 0x0F; }

 private:
  static constexpr std::uint8_t kAccessPort = 1U << 0;
  static constexpr std::uint8_t kRead = 1U << 1;
  static constexpr std::uint8_t kAddress2 = 1U << 2;
  static constexpr std::uint8_t kAddress3 = 1U << 3;
  static constexpr std::uint8_t kMatchValue = 1U << 4;
  static constexpr std::uint8_t kMatchMask = 1U << 5;

  std::uint8_t bits_;
};

/// One step of a batch.
struct Operation {
  Request request = Request::read_buffer();
  /// The value to write, to wait for, or to use as the mask.
  std::uint32_t data = 0;
};

/// What came back from one access.
struct Answer {
  Ack ack = Ack::NoResponse;
  /// The value read; meaningless unless the access was a read and `ack` is `Ok`.
  std::uint32_t value = 0;
};

}  // namespace dseg::debug
