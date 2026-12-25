#pragma once

#include <cstdint>

#include "board/target_supply.hpp"
#include "core/byte_io.hpp"
#include "debug/dap_outcome.hpp"

namespace dseg::debug {

/// The probe's own CMSIS-DAP commands for the target's supply.
///
/// | Command | Request                  | Answer                                              |
/// |---------|--------------------------|-----------------------------------------------------|
/// | `0x80`  | 1 to switch on, 0 to off | status, then the supply in millivolts, as 16 bits    |
/// | `0x81`  | nothing                  | the supply, then nRESET, in millivolts, 16 bits each |
///
/// A voltage that could not be measured reads as 0.
class SupplyCommands {
 public:
  /// `supply` has to outlive this object.
  explicit SupplyCommands(board::TargetSupply& supply) : supply_{supply} {}

  /// Runs the command `id`, whose byte has been taken off `request` and put into `response`.
  [[nodiscard]] DapOutcome run(std::uint8_t id, core::ByteReader& request,
                               core::ByteWriter& response);

 private:
  enum class Command : std::uint8_t { Switch = 0x80, Voltages = 0x81 };

  [[nodiscard]] DapOutcome switch_supply(core::ByteReader& request, core::ByteWriter& response);

  board::TargetSupply& supply_;
};

}  // namespace dseg::debug
