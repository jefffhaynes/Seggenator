#include "debug/supply_commands.hpp"

#include <utility>

namespace dseg::debug {

using core::ByteReader;
using core::ByteWriter;

DapOutcome SupplyCommands::run(std::uint8_t id, ByteReader& request, ByteWriter& response) {
  switch (Command{id}) {
    case Command::Switch:
      return switch_supply(request, response);
    case Command::Voltages:
      response.u16(supply_.millivolts().value_or(0));
      response.u16(supply_.reset_millivolts().value_or(0));
      return DapOutcome::Answered;
  }
  return DapOutcome::Unknown;
}

DapOutcome SupplyCommands::switch_supply(ByteReader& request, ByteWriter& response) {
  const std::uint8_t on = request.u8();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  // A host that sends anything else means something the probe does not know, so nothing changes.
  bool done = on <= 1;
  if (on == 1) {
    done = supply_.switch_on();
  } else if (on == 0) {
    supply_.switch_off();
  }
  response.u8(std::to_underlying(done ? DapStatus::Ok : DapStatus::Error));
  response.u16(supply_.millivolts().value_or(0));
  return DapOutcome::Answered;
}

}  // namespace dseg::debug
