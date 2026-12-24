#include "simulator/serial_model.hpp"

#include <format>

#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

constexpr std::uint32_t kRemap2 = 0x1C;

}  // namespace

std::uint32_t PinRemapModel::read(std::uint32_t offset, std::uint64_t /*now*/) {
  if (offset != kRemap2) {
    throw Failure{std::format("read of pin remap register {:#x}", offset)};
  }
  return remap2_;
}

void PinRemapModel::write(std::uint32_t offset, std::uint32_t value, std::uint64_t /*now*/) {
  if (offset != kRemap2) {
    throw Failure{std::format("write to pin remap register {:#x}", offset)};
  }
  remap2_ = value;
}

bool PinRemapModel::usart1_on_pa8() const { return ((remap2_ >> 26) & 1) != 0; }

}  // namespace dseg::simulator
