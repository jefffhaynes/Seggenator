#pragma once

#include <cstdint>

namespace dseg::debug {

/// The status byte that begins the answers to most CMSIS-DAP commands.
enum class DapStatus : std::uint8_t { Ok = 0x00, Error = 0xFF };

/// What came of a CMSIS-DAP command. The handler of a command returns it, and `Dap` completes the
/// answer.
enum class DapOutcome : std::uint8_t {
  Ok,         ///< The answer is `DapStatus::Ok` and nothing else.
  Error,      ///< The answer is `DapStatus::Error` and nothing else.
  Answered,   ///< The handler has written an answer of its own.
  Unknown,    ///< The probe does not have this command.
  Truncated,  ///< The packet ended before the command did, which has therefore had no effect.
};

}  // namespace dseg::debug
