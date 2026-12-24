#include "simulator/interrupt_controller.hpp"

#include <algorithm>
#include <format>

#include "chip/interrupt_table.hpp"
#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

using chip::InterruptTable;

constexpr std::uint8_t kTimer6 = 70;

// The first DMA channel's interrupt, for each controller.
constexpr std::uint8_t kDma1Channel1 = 27;
constexpr std::uint8_t kDma2Channel1 = 72;

/// The numbers after each of those that belong to the same controller.
constexpr std::uint8_t kDma1Channels = 7;
constexpr std::uint8_t kDma2Channels = 5;

}  // namespace

bool InterruptController::waiting() const {
  if (!timer_.interrupts() && !dma1_.any_completed() && !dma2_.any_completed()) {
    return false;
  }
  return std::ranges::any_of(InterruptTable::kEntries, [this](const InterruptTable::Entry& entry) {
    return waiting(entry.interrupt.number());
  });
}

void InterruptController::handle() const {
  for (const InterruptTable::Entry& entry : InterruptTable::kEntries) {
    if (!waiting(entry.interrupt.number())) {
      continue;
    }
    entry.handle();
    if (waiting(entry.interrupt.number())) {
      throw Failure{"an interrupt handler left its interrupt pending, so it would run for ever"};
    }
  }
}

bool InterruptController::waiting(std::uint8_t number) const {
  if (((enabled_.at(number / 32) >> (number % 32)) & 1) == 0) {
    return false;
  }
  if (number == kTimer6) {
    return timer_.interrupts();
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
