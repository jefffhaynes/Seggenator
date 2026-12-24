#include "chip/pin_remap.hpp"

#include <cstdint>

#include "chip/peripheral.hpp"
#include "chip/register.hpp"

namespace dseg::chip {
namespace {

/// USART1's choice of pins has its high bit here and its low bit in another register. That one is 0
/// after a reset and stays that way: it also holds the switch for the chip's own debug port, which
/// does not read back, so writing the register could turn that port off.
struct Remap2 {
  std::uint32_t others : 26;
  std::uint32_t usart1_high : 1;
  std::uint32_t reserved_27 : 5;
};

constexpr Register<Remap2> kRemap2{0x4001'001C};

}  // namespace

void PinRemap::use_usart1_second_pins() {
  kPinRemap.enable();
  kRemap2.modify([](Remap2& remap) { remap.usart1_high = 1; });
}

}  // namespace dseg::chip
