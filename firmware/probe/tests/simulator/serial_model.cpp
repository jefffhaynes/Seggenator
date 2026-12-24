#include "simulator/serial_model.hpp"

#include <algorithm>
#include <format>

#include "chip/interrupt_table.hpp"
#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

using chip::InterruptTable;

constexpr std::uint32_t kRemap2 = 0x1C;

// The first DMA channel's interrupt, for each controller.
constexpr std::uint8_t kDma1Channel1 = 27;
constexpr std::uint8_t kDma2Channel1 = 72;

/// The numbers after each of those that belong to the same controller.
constexpr std::uint8_t kDma1Channels = 7;
constexpr std::uint8_t kDma2Channels = 5;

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

bool SerialModel::interrupt_pending() const {
  if (!dma1_.any_completed() && !dma2_.any_completed()) {
    return false;
  }
  return std::ranges::any_of(InterruptTable::kEntries, [this](const InterruptTable::Entry& entry) {
    return pending(entry.interrupt.number());
  });
}

void SerialModel::handle_interrupts() const {
  for (const InterruptTable::Entry& entry : InterruptTable::kEntries) {
    if (!pending(entry.interrupt.number())) {
      continue;
    }
    entry.handle();
    if (pending(entry.interrupt.number())) {
      throw Failure{"an interrupt handler left its interrupt pending, so it would run for ever"};
    }
  }
}

bool SerialModel::pending(std::uint8_t number) const {
  if (((enabled_.at(number / 32) >> (number % 32)) & 1) == 0) {
    return false;
  }
  if (number >= kDma1Channel1 && number < kDma1Channel1 + kDma1Channels) {
    return dma1_.interrupts(number - kDma1Channel1 + 1U);
  }
  if (number >= kDma2Channel1 && number < kDma2Channel1 + kDma2Channels) {
    return dma2_.interrupts(number - kDma2Channel1 + 1U);
  }
  throw Failure{std::format("interrupt {} was turned on, which the model does not know", number)};
}

}  // namespace dseg::simulator
