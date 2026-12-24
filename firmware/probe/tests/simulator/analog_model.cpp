#include "simulator/analog_model.hpp"

#include <algorithm>
#include <cmath>
#include <format>

#include "chip/clock_tree.hpp"
#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

using chip::ClockTree;

constexpr std::uint32_t kStatus = 0x00;
constexpr std::uint32_t kControl2 = 0x08;
constexpr std::uint32_t kSampleTimes1 = 0x0C;
constexpr std::uint32_t kSampleTimes2 = 0x10;
constexpr std::uint32_t kSequenceLength = 0x2C;
constexpr std::uint32_t kSequence = 0x34;
constexpr std::uint32_t kData = 0x4C;

constexpr std::uint32_t kConverted = 1U << 1;

constexpr std::uint32_t kEnable = 1U << 0;
constexpr std::uint32_t kCalibrate = 1U << 2;
constexpr std::uint32_t kResetCalibration = 1U << 3;
constexpr std::uint32_t kStart = 1U << 22;
/// With the internal channels, an input buffer goes on that must be off for a calibration.
constexpr std::uint32_t kInternalChannels = 1U << 23;
/// Started by the program, one conversion at a time.
constexpr std::uint32_t kExpectedMode = kEnable | (0b111U << 17) | (1U << 20);

constexpr double kFullScale = 4'095;
constexpr std::uint32_t kReferenceChannel = 17;
constexpr double kReferenceMillivolts = 1'200;
/// The chip's own supply, which is a little off, as a regulator's output is.
constexpr double kChipMillivolts = 3'340;
/// What every reading is off by until the program corrects it.
constexpr std::int32_t kOffset = 23;

constexpr double kProbeMillivolts = 3'300;

/// How fast the target's capacitors charge from the probe's switch, which opens slowly, and
/// discharge without a supply, in core clock cycles.
constexpr double kCharging = 4e-3 * ClockTree::kHclkHz;
constexpr double kDischarging = 5e-3 * ClockTree::kHclkHz;
/// 1 MOhm twice and 10 nF for the reset line, 100 kOhm twice and 100 nF for the supply.
constexpr double kFilter = 5e-3 * ClockTree::kHclkHz;

}  // namespace

std::uint32_t AnalogModel::read(std::uint32_t offset, std::uint64_t now) {
  if (calibrating_until_ && now >= *calibrating_until_ && !broken_) {
    calibrating_until_.reset();
    control2_ &= ~(kCalibrate | kResetCalibration);
  }
  if (converting_until_ && now >= *converting_until_ && !broken_) {
    settle(*converting_until_);
    converting_until_.reset();
    data_ = convert(sequence_);
    converted_ = true;
  }
  switch (offset) {
    case kStatus:
      return converted_ ? kConverted : 0;
    case kControl2:
      return control2_;
    case kData:
      converted_ = false;
      return data_;
    default:
      throw Failure{std::format("read of ADC register {:#x}", offset)};
  }
}

void AnalogModel::write(std::uint32_t offset, std::uint32_t value, std::uint64_t now) {
  if (converting_until_ && !broken_) {
    throw Failure{"the ADC was disturbed during a conversion"};
  }
  switch (offset) {
    case kStatus:
      converted_ = converted_ && (value & kConverted) != 0;
      break;
    case kControl2: {
      constexpr std::uint32_t kSteps = kStart | kCalibrate | kResetCalibration;
      if ((value & ~(kSteps | kInternalChannels)) != kExpectedMode) {
        throw Failure{std::format("the ADC was set up with control bits {:#x}", value)};
      }
      const std::uint32_t before = control2_;
      control2_ = value & ~kStart;
      if (!on_since_) {
        on_since_ = now;
      }
      if ((value & kResetCalibration) != 0 && (before & kResetCalibration) == 0) {
        calibrating_until_ = now + (4 * cycle());
      }
      if ((value & kCalibrate) != 0 && (before & kCalibrate) == 0) {
        calibrate(now);
      }
      if ((value & kStart) != 0) {
        start(now);
      }
      break;
    }
    case kSampleTimes1:
      sample_times1_ = value;
      break;
    case kSampleTimes2:
      sample_times2_ = value;
      break;
    case kSequenceLength:
      if (value != 0) {
        throw Failure{"the ADC was set to convert several channels in a row"};
      }
      break;
    case kSequence:
      sequence_ = value;
      break;
    default:
      throw Failure{std::format("write to ADC register {:#x}", offset)};
  }
}

void AnalogModel::reset() {
  control2_ = 0;
  sample_times1_ = 0;
  sample_times2_ = 0;
  sequence_ = 0;
  data_ = 0;
  converted_ = false;
  on_since_.reset();
  converting_until_.reset();
  calibrating_until_.reset();
  calibrations_ = 0;
}

void AnalogModel::keep_target_side(const AnalogModel& before, std::uint64_t now) {
  broken_ = before.broken_;
  powers_ = before.powers_;
  resets_ = before.resets_;
  shorted_ = before.shorted_;
  target_supply_ = before.target_supply_;
  supply_ = before.supply_;
  filtered_supply_ = before.filtered_supply_;
  filtered_reset_ = before.filtered_reset_;
  settled_at_ = before.settled_at_;
  set_outputs(false, false, now);
}

void AnalogModel::set_outputs(bool powers, bool resets, std::uint64_t now) {
  if (powers != powers_ || resets != resets_) {
    settle(now);
    powers_ = powers;
    resets_ = resets;
  }
}

void AnalogModel::start_with_target_supply(double millivolts) {
  target_supply_ = millivolts;
  supply_ = millivolts;
  filtered_supply_ = millivolts;
  filtered_reset_ = millivolts;
}

void AnalogModel::set_target_supply(double millivolts, std::uint64_t now) {
  settle(now);
  target_supply_ = millivolts;
  if (millivolts > 0) {
    supply_ = millivolts;
  }
}

void AnalogModel::set_shorted(bool shorted, std::uint64_t now) {
  settle(now);
  shorted_ = shorted;
}

double AnalogModel::supply_millivolts(std::uint64_t now) {
  settle(now);
  return supply_;
}

void AnalogModel::settle(std::uint64_t now) {
  // The filters follow lines that are moving themselves, so this goes in small steps for as long as
  // anything can still move.
  constexpr std::uint64_t kStep = ClockTree::kHclkHz / 10'000;
  constexpr unsigned kMostSteps = 1'000;
  for (unsigned step = 0; step < kMostSteps && now - settled_at_ > kStep; ++step) {
    settle_step(settled_at_ + kStep);
  }
  settle_step(now);
}

void AnalogModel::settle_step(std::uint64_t now) {
  const auto elapsed = static_cast<double>(now - settled_at_);
  settled_at_ = now;
  const auto approach = [elapsed](double value, double end, double time) {
    return end + ((value - end) * std::exp(-elapsed / time));
  };
  if (shorted_) {
    supply_ = 0;
  } else {
    const double end = std::max(target_supply_, powers_ ? kProbeMillivolts : 0);
    supply_ = approach(supply_, end, end > supply_ ? kCharging : kDischarging);
  }
  filtered_supply_ = approach(filtered_supply_, supply_, kFilter);
  // The target's own pull-up holds its reset line at its supply.
  filtered_reset_ = approach(filtered_reset_, resets_ ? 0 : supply_, kFilter);
}

std::uint32_t AnalogModel::convert(std::uint32_t channel) const {
  const double millivolts = [&] {
    switch (channel) {
      case 4:
        return filtered_supply_ / 2;
      case 12:
        return filtered_reset_ / 2;
      case kReferenceChannel:
        return kReferenceMillivolts;
      default:
        throw Failure{std::format("the ADC was asked for channel {}", channel)};
    }
  }();
  const double ideal = millivolts / kChipMillivolts * kFullScale;
  return static_cast<std::uint32_t>(std::clamp(std::round(ideal) + kOffset, 0.0, kFullScale));
}

void AnalogModel::start(std::uint64_t now) {
  if (calibrations_ == 0 || calibrating_until_) {
    throw Failure{"the ADC was used before it was calibrated"};
  }
  if (sequence_ == kReferenceChannel && (control2_ & kInternalChannels) == 0) {
    throw Failure{"the ADC was asked for its reference with the internal channels off"};
  }
  // Behind dividers of up to 1 MOhm, only the longest time will do.
  constexpr std::uint32_t kLongest = 0b111;
  if (sample_time(sequence_) != kLongest) {
    throw Failure{std::format("the ADC samples channel {} for too short a time", sequence_)};
  }
  constexpr std::uint64_t kConversion = 252;
  converting_until_ = now + (kConversion * cycle());
}

void AnalogModel::calibrate(std::uint64_t now) {
  constexpr std::uint64_t kPowerUp = ClockTree::kHclkHz / 1'000'000;
  if (!on_since_ || now - *on_since_ < kPowerUp) {
    throw Failure{"the ADC was calibrated before it had powered up"};
  }
  if ((control2_ & kInternalChannels) != 0) {
    throw Failure{"the ADC was calibrated with its input buffer on"};
  }
  constexpr std::uint64_t kCalibration = 83;
  constexpr std::int32_t kHalfScale = 2'048;
  calibrating_until_ = now + (kCalibration * cycle());
  // No two calibrations quite agree.
  const std::int32_t noise = static_cast<std::int32_t>(calibrations_ % 3) - 1;
  data_ = static_cast<std::uint32_t>(kHalfScale + kOffset + noise);
  ++calibrations_;
}

std::uint64_t AnalogModel::cycle() const {
  const std::uint32_t bus_bits = (clock_configuration_ >> 11) & 0b111;
  const std::uint32_t adc_bits = (clock_configuration_ >> 14) & 0b11;
  const std::uint64_t bus_divider = bus_bits < 0b100 ? 1U : 2U << (bus_bits & 0b11);
  const std::uint64_t divider = bus_divider * 2 * (adc_bits + 1);
  constexpr std::uint64_t kFastestHz = 14'000'000;
  if (ClockTree::kHclkHz / divider > kFastestHz) {
    throw Failure{"the ADC's clock is too fast"};
  }
  return divider;
}

std::uint32_t AnalogModel::sample_time(std::uint32_t channel) const {
  const std::uint32_t times = channel >= 10 ? sample_times1_ : sample_times2_;
  return (times >> (3 * (channel % 10))) & 0b111;
}

}  // namespace dseg::simulator
