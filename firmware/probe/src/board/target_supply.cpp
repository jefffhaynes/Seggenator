#include "board/target_supply.hpp"

#include <algorithm>
#include <limits>

#include "board/pins.hpp"
#include "chip/watchdog.hpp"

namespace dseg::board {
namespace {

using chip::Adc;

/// Up to here nothing powers the target.
constexpr std::uint16_t kDeadMillivolts = 300;

/// What the probe's own 3.3 V may measure, load and tolerances included.
constexpr std::uint16_t kLowestMillivolts = 3'000;
constexpr std::uint16_t kHighestMillivolts = 3'500;

/// The time a target's capacitors get to charge.
constexpr std::chrono::milliseconds kSettling{20};

}  // namespace

bool TargetSupply::switch_on() const {
  if (is_on()) {
    return true;
  }
  if (const auto before = millivolts(); !before || *before > kDeadMillivolts) {
    return false;
  }
  kTargetPower.set_high();
  chip::Watchdog::wait(kSettling);
  if (const auto after = millivolts(); !after || *after < kLowestMillivolts) {
    switch_off();
    return false;
  }
  return true;
}

void TargetSupply::switch_off() { kTargetPower.set_low(); }

bool TargetSupply::is_on() { return kTargetPower.is_high(); }

void TargetSupply::watch() {
  if (!next_check_.expired()) {
    return;
  }
  next_check_ = chip::Deadline{kCheckInterval};
  if (!is_on()) {
    return;
  }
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
  if (!adc_) {
    return false;
  }
  // Both dividers halve, so the readings compare as the voltages do.
  const auto supply = adc_->read(Adc::Channel::TargetSupply);
  const auto reset = adc_->read(Adc::Channel::TargetReset);
  return supply && reset && 2 * *reset > *supply;
}

std::optional<std::uint16_t> TargetSupply::read(Adc::Channel channel) const {
  if (!adc_) {
    return std::nullopt;
  }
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
