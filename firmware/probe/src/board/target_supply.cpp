#include "board/target_supply.hpp"

#include <algorithm>
#include <limits>

#include "board/pins.hpp"
#include "chip/interrupt_lock.hpp"
#include "chip/time.hpp"
#include "chip/watchdog.hpp"
#include "core/callback.hpp"

namespace dseg::board {
namespace {

using chip::Adc;

/// Up to here nothing powers the target.
constexpr std::uint16_t kDeadMillivolts = 300;

/// What the probe's own 3.3 V may measure, load and tolerances included.
constexpr std::uint16_t kLowestMillivolts = 3'000;
constexpr std::uint16_t kHighestMillivolts = 3'500;

/// How long the voltage may take to get there: the switch opens slowly, the target's capacitors
/// have to charge, and the filter in front of the converter adds a few milliseconds.
constexpr std::chrono::milliseconds kLongestRise{50};
/// It is measured this often on its way, and has to be in range this many times in a row. On its
/// way to a higher voltage it would pass through the range faster than that.
constexpr std::chrono::milliseconds kRiseStep{1};
constexpr unsigned kSteadyReadings = 10;

constexpr std::chrono::milliseconds kCheckInterval{10};

}  // namespace

bool TargetSupply::switch_on() {
  if (is_on()) {
    return true;
  }
  if (const auto before = millivolts(); !before || *before > kDeadMillivolts) {
    return false;
  }
  kTargetPower.set_high();
  const chip::Deadline patience{kLongestRise};
  for (unsigned steady = 0; steady < kSteadyReadings;) {
    chip::CycleClock::wait(kRiseStep);
    const auto voltage = millivolts();
    const bool too_low = voltage && *voltage < kLowestMillivolts;
    if (!voltage || *voltage > kHighestMillivolts || (too_low && patience.expired())) {
      switch_off();
      return false;
    }
    steady = too_low ? 0 : steady + 1;
  }
  guard_.emplace(kCheckInterval, core::Callback::to<&TargetSupply::check>(*this));
  return true;
}

void TargetSupply::switch_off() {
  // `check` does the same from its interrupt, and must not find the timer half gone.
  const chip::InterruptLock lock;
  kTargetPower.set_low();
  guard_.reset();
}

bool TargetSupply::is_on() const { return kTargetPower.is_high(); }

void TargetSupply::check() {
  const auto voltage = millivolts();
  if (!voltage || *voltage < kLowestMillivolts || *voltage > kHighestMillivolts) {
    switch_off();
  }
}

std::optional<std::uint16_t> TargetSupply::millivolts() const {
  return read(Adc::Channel::TargetSupply);
}

std::optional<std::uint16_t> TargetSupply::reset_millivolts() const {
  return read(Adc::Channel::TargetReset);
}

bool TargetSupply::reset_is_high() const {
  const auto supply = millivolts();
  const auto reset = reset_millivolts();
  return supply && reset && *supply > kDeadMillivolts && 2 * *reset > *supply;
}

std::optional<std::uint16_t> TargetSupply::read(Adc::Channel channel) const {
  if (!adc_) {
    return std::nullopt;
  }
  // The converter does one thing at a time, and `check` uses it from an interrupt.
  const chip::InterruptLock lock;
  // Readings are fractions of the chip's own supply, which is not exactly 3.3 V. Comparing with
  // the internal reference leaves it out.
  const auto reference = adc_->read(Adc::Channel::InternalReference);
  const auto reading = adc_->read(channel);
  if (!reference || *reference == 0 || !reading) {
    return std::nullopt;
  }
  constexpr std::uint32_t kDivider = 2;
  constexpr std::uint32_t kMost = std::numeric_limits<std::uint16_t>::max();
  return static_cast<std::uint16_t>(
      std::min(*reading * kDivider * Adc::kReferenceMillivolts / *reference, kMost));
}

}  // namespace dseg::board
