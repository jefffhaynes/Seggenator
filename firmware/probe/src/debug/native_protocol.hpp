#pragma once

#include <cstddef>
#include <cstdint>
#include <span>

#include "board/target_supply.hpp"
#include "core/byte_io.hpp"
#include "debug/session.hpp"

namespace dseg::debug {

/// The probe's side of dseg's own protocol, which `crates/dseg-proto` defines.
///
/// A frame is a header of 8 bytes and a payload. The host sends a request and gets one answer with
/// the same tag. The main difference from CMSIS-DAP is that a request may be longer than a USB
/// packet, so that more register transfers go into one round trip.
///
/// The protocol does not know scan chains. In JTAG, the target has to be the only device on its
/// chain.
class NativeProtocol {
 public:
  /// The largest request and answer, header included.
  static constexpr std::size_t kMaxFrame = 2'048;
  static constexpr std::size_t kHeaderLength = 8;

  /// `session` and `supply` have to outlive this object.
  NativeProtocol(Session& session, const board::TargetSupply& supply)
      : session_{session}, supply_{supply} {}

  /// How long the frame that begins with `header` says it is, or nothing if `header` is not all
  /// there. May be more than `kMaxFrame`.
  [[nodiscard]] static std::size_t frame_length(std::span<const std::uint8_t> header);

  /// Carries out the request in `frame` and writes the answer to `response`, which has room for
  /// `kMaxFrame` bytes. Returns the answer's length: 0 for a frame of another version of the
  /// protocol, or too short to have a header.
  [[nodiscard]] std::size_t handle(std::span<const std::uint8_t> frame,
                                   std::span<std::uint8_t> response);

 private:
  enum class Command : std::uint8_t {
    Info = 1,
    SetClock = 2,
    Connect = 3,
    Disconnect = 4,
    Sequence = 5,
    Transfer = 6,
    SetReset = 7,
    ReadVoltage = 8,
  };

  enum class Status : std::uint8_t {
    Ok = 0,
    UnknownCommand = 1,
    Malformed = 2,
    NotConnected = 4,  ///< Also after CMSIS-DAP has taken the cable.
    Internal = 5,
  };

  /// Runs a command. A payload with a byte too few or too many has no effect and is `Malformed`.
  [[nodiscard]] Status run(Command command, core::ByteReader& request, core::ByteWriter& response);

  // One function per command. Each writes its answer's payload only if it returns `Ok`.
  [[nodiscard]] static Status info(core::ByteWriter& response);
  [[nodiscard]] Status set_clock(core::ByteReader& request, core::ByteWriter& response);
  [[nodiscard]] Status connect(core::ByteReader& request);
  [[nodiscard]] Status sequence(core::ByteReader& request);
  [[nodiscard]] Status transfer(core::ByteReader& request, core::ByteWriter& response);
  [[nodiscard]] Status read_voltage(core::ByteWriter& response) const;
  [[nodiscard]] Status set_reset(core::ByteReader& request);

  /// Whether the request had all of its fields and nothing after them.
  [[nodiscard]] static bool complete(const core::ByteReader& request) {
    return request.ok() && request.remaining() == 0;
  }

  Session& session_;
  const board::TargetSupply& supply_;
};

}  // namespace dseg::debug
