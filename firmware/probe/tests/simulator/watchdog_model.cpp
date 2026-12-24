#include "simulator/watchdog_model.hpp"

#include <algorithm>
#include <format>

#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

constexpr std::uint32_t kKey = 0x00;
constexpr std::uint32_t kPrescaler = 0x04;
constexpr std::uint32_t kReload = 0x08;

constexpr std::uint32_t kUnlock = 0x5555;
constexpr std::uint32_t kFeed = 0xAAAA;
constexpr std::uint32_t kStart = 0xCCCC;

/// The fastest that its oscillator may be. 40 kHz is usual.
constexpr double kFastestHz = 60'000;

}  // namespace

void WatchdogModel::write(std::uint32_t offset, std::uint32_t value, std::uint64_t now) {
  if (offset == kKey) {
    unlocked_ = value == kUnlock;
    if (value == kStart || (value == kFeed && running())) {
      feed(now);
    }
    return;
  }
  if (!unlocked_) {
    throw Failure{"the watchdog was set up while locked"};
  }
  switch (offset) {
    case kPrescaler:
      if (value > 0b111) {
        throw Failure{std::format("the watchdog has no prescaler {}", value)};
      }
      prescaler_ = value;
      break;
    case kReload:
      if (value > 0xFFF) {
        throw Failure{std::format("the watchdog can't count from {}", value)};
      }
      reload_ = value;
      break;
    default:
      throw Failure{std::format("write to watchdog register {:#x}", offset)};
  }
}

void WatchdogModel::check(std::uint64_t now) const {
  if (!running()) {
    return;
  }
  // It divides by 4 to 256.
  const double ticks = static_cast<double>(reload_ + 1) * (4U << std::min(prescaler_, 6U));
  if (static_cast<double>(now - *fed_at_) > clocks_.cycles(ticks / kFastestHz)) {
    throw Failure{"the watchdog was not fed in time"};
  }
}

void WatchdogModel::feed(std::uint64_t now) {
  if (fed_at_) {
    longest_unfed_ = std::max(longest_unfed_, now - *fed_at_);
  }
  fed_at_ = now;
}

}  // namespace dseg::simulator
