#include "simulator/timer_model.hpp"

#include <format>

#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

constexpr std::uint32_t kControl = 0x00;
constexpr std::uint32_t kInterruptEnable = 0x0C;
constexpr std::uint32_t kStatus = 0x10;
constexpr std::uint32_t kEvents = 0x14;
constexpr std::uint32_t kPrescaler = 0x28;
constexpr std::uint32_t kLimit = 0x2C;

constexpr std::uint32_t kEnable = 1U << 0;
constexpr std::uint32_t kUpdated = 1U << 0;
constexpr std::uint32_t kUpdateNow = 1U << 0;

}  // namespace

std::uint32_t TimerModel::read(std::uint32_t offset, std::uint64_t now) {
  advance(now);
  switch (offset) {
    case kControl:
      return running() ? kEnable : 0;
    case kInterruptEnable:
      return interrupt_enabled_ ? 1 : 0;
    case kStatus:
      return updated_ ? kUpdated : 0;
    default:
      throw Failure{std::format("read of timer register {:#x}", offset)};
  }
}

void TimerModel::write(std::uint32_t offset, std::uint32_t value, std::uint64_t now) {
  advance(now);
  switch (offset) {
    case kControl:
      if ((value & ~kEnable) != 0) {
        throw Failure{std::format("the timer was set up with control bits {:#x}", value)};
      }
      if ((value & kEnable) == 0) {
        next_update_.reset();
      } else if (!running()) {
        next_update_ = now + period();
      }
      break;
    case kInterruptEnable:
      interrupt_enabled_ = (value & 1) != 0;
      break;
    case kStatus:
      // Writing 0 clears the flag, and writing 1 leaves it alone.
      updated_ = updated_ && (value & kUpdated) != 0;
      break;
    case kEvents:
      if (value != kUpdateNow) {
        throw Failure{std::format("the timer was asked for the events {:#x}", value)};
      }
      active_prescaler_ = prescaler_;
      updated_ = true;
      if (running()) {
        next_update_ = now + period();
      }
      break;
    case kPrescaler:
      prescaler_ = value;
      break;
    case kLimit:
      if (value == 0) {
        throw Failure{"a timer with a limit of 0 stands still"};
      }
      limit_ = value;
      break;
    default:
      throw Failure{std::format("write to timer register {:#x}", offset)};
  }
}

void TimerModel::reset() {
  prescaler_ = 0;
  active_prescaler_ = 0;
  limit_ = kNoLimit;
  interrupt_enabled_ = false;
  updated_ = false;
  next_update_.reset();
}

void TimerModel::advance(std::uint64_t now) {
  while (next_update_ && *next_update_ <= now) {
    active_prescaler_ = prescaler_;
    updated_ = true;
    *next_update_ += period();
  }
}

std::uint64_t TimerModel::period() const {
  // A timer runs at its bus's clock, or at twice that if the bus divides the core's.
  const std::uint32_t bus_bits = (clock_configuration_ >> 8) & 0b111;
  const std::uint64_t tick = bus_bits < 0b100 ? 1U : 1U << (bus_bits & 0b11);
  return tick * (std::uint64_t{active_prescaler_} + 1) * (std::uint64_t{limit_} + 1);
}

}  // namespace dseg::simulator
