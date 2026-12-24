#include "simulator/gpio_model.hpp"

#include <format>

#include "simulator/failure.hpp"

namespace dseg::simulator {

using chip::PinBank;
using chip::PinMode;

std::uint32_t GpioModel::read(std::uint32_t offset) const {
  switch (offset) {
    case 0x00:
      return configuration_[0];
    case 0x04:
      return configuration_[1];
    case 0x0C:
      return latches_;
    default:
      throw Failure{std::format("read of GPIO register {:#x}", offset)};
  }
}

void GpioModel::write(std::uint32_t offset, std::uint32_t value) {
  switch (offset) {
    case 0x00:
      configuration_[0] = value;
      break;
    case 0x04:
      configuration_[1] = value;
      break;
    case 0x10:
      // The low half sets, the high half clears, and setting wins.
      latches_ = ((latches_ & ~(value >> 16)) | value) & 0xFFFF;
      break;
    case 0x14:
      latches_ &= ~value;
      break;
    default:
      throw Failure{std::format("write to GPIO register {:#x}", offset)};
  }
}

PinMode GpioModel::mode(std::size_t pin) const {
  const std::uint32_t field = (configuration_.at(pin / 8) >> (4 * (pin % 8))) & 0xF;
  if (field == PinBank::field(PinMode::PullUp)) {
    return latch(pin) ? PinMode::PullUp : PinMode::PullDown;
  }
  for (const PinMode mode :
       {PinMode::Analog, PinMode::Floating, PinMode::Output, PinMode::Alternate}) {
    if (field == PinBank::field(mode)) {
      return mode;
    }
  }
  throw Failure{std::format("pin {} has the unused configuration {:#x}", pin, field)};
}

}  // namespace dseg::simulator
