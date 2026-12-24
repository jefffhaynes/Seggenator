#include "debug/supply_commands.hpp"

namespace dseg::debug {

using core::ByteReader;
using core::ByteWriter;

bool SupplyCommands::run(std::uint8_t id, ByteReader& request, ByteWriter& response) {
  switch (Command{id}) {
    case Command::Switch:
      switch_supply(request, response);
      return true;
    case Command::Voltages:
      response.u16(supply_.millivolts().value_or(0));
      response.u16(supply_.reset_millivolts().value_or(0));
      return true;
  }
  return false;
}

void SupplyCommands::switch_supply(ByteReader& request, ByteWriter& response) {
  constexpr std::uint8_t kOk = 0x00;
  constexpr std::uint8_t kError = 0xFF;
  const bool on = request.u8() != 0;
  if (!request.ok()) {
    return;
  }
  bool done = true;
  if (on) {
    done = supply_.switch_on();
  } else {
    board::TargetSupply::switch_off();
  }
  response.u8(done ? kOk : kError);
  response.u16(supply_.millivolts().value_or(0));
}

}  // namespace dseg::debug
