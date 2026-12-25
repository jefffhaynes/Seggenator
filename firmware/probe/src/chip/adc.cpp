#include "chip/adc.hpp"

#include <algorithm>
#include <chrono>
#include <utility>

#include "chip/bounded_poll.hpp"
#include "chip/peripheral.hpp"
#include "chip/register.hpp"
#include "chip/time.hpp"

namespace dseg::chip {
namespace {

struct Status {
  std::uint32_t watchdog : 1;
  std::uint32_t converted : 1;
  std::uint32_t injected_converted : 1;
  std::uint32_t injected_started : 1;
  std::uint32_t started : 1;
  std::uint32_t reserved_5 : 27;
};

struct Control2 {
  std::uint32_t enable : 1;
  std::uint32_t continuous : 1;
  std::uint32_t calibrate : 1;
  std::uint32_t reset_calibration : 1;
  std::uint32_t reserved_4 : 4;
  std::uint32_t dma : 1;
  std::uint32_t reserved_9 : 2;
  std::uint32_t align_left : 1;
  std::uint32_t injected_trigger : 4;
  std::uint32_t reserved_16 : 1;
  std::uint32_t trigger : 3;
  std::uint32_t triggered : 1;
  std::uint32_t start_injected : 1;
  std::uint32_t start : 1;
  std::uint32_t internal_channels : 1;
  std::uint32_t reserved_24 : 8;
};

constexpr Register<Status> kStatus{0x4001'2400};
constexpr Register<Control2> kControl2{0x4001'2408};
/// Channels 10 to 17, then 0 to 9, 3 bits each.
constexpr RawRegister kSampleTimes1{0x4001'240C};
constexpr RawRegister kSampleTimes2{0x4001'2410};
/// How many channels one start converts, less one, and which.
constexpr RawRegister kSequenceLength{0x4001'242C};
constexpr RawRegister kSequence{0x4001'2434};
constexpr RawRegister kData{0x4001'244C};

constexpr std::uint32_t kTriggeredByProgram = 0b111;

/// 239.5 cycles of the ADC's clock, the longest there is: the inputs come from dividers of up to
/// 1 MOhm, each with a capacitor behind it.
constexpr std::uint32_t kLongestSample = 0b111;

/// The converter's steps take up to 3,100 core clock cycles, and a poll at least a few.
using Step = BoundedPoll<20'000>;

}  // namespace

std::optional<Adc> Adc::start() {
  constexpr std::int32_t kCalibrations = 8;
  constexpr std::chrono::microseconds kPowerUp{10};

  const auto sample_time = [](Channel channel) {
    return kLongestSample << (3U * (std::to_underlying(channel) % 10U));
  };
  kAdc1.enable();
  kSampleTimes1.write(sample_time(Channel::TargetReset) | sample_time(Channel::InternalReference));
  kSampleTimes2.write(sample_time(Channel::TargetSupply));
  kSequenceLength.write(0);
  kControl2.write({
      .enable = 1,
      .continuous = 0,
      .calibrate = 0,
      .reset_calibration = 0,
      .reserved_4 = 0,
      .dma = 0,
      .reserved_9 = 0,
      .align_left = 0,
      .injected_trigger = 0,
      .reserved_16 = 0,
      .trigger = kTriggeredByProgram,
      .triggered = 1,
      .start_injected = 0,
      .start = 0,
      .internal_channels = 0,
      .reserved_24 = 0,
  });
  CycleClock::wait(kPowerUp);

  std::int32_t sum = 0;
  for (std::int32_t calibration = 0; calibration < kCalibrations; ++calibration) {
    const auto correction = calibrate();
    if (!correction) {
      return std::nullopt;
    }
    sum += *correction;
  }

  // Only now, because this turns the input buffer on, and the calibration needs it off.
  kControl2.modify([](Control2& control) { control.internal_channels = 1; });
  CycleClock::wait(kPowerUp);
  return Adc{sum / kCalibrations};
}

std::optional<std::int32_t> Adc::calibrate() {
  constexpr std::int32_t kHalfScale = 2'048;
  kControl2.modify([](Control2& control) { control.reset_calibration = 1; });
  if (!Step::until([] { return kControl2.read().reset_calibration == 0; })) {
    return std::nullopt;
  }
  kControl2.modify([](Control2& control) { control.calibrate = 1; });
  if (!Step::until([] { return kControl2.read().calibrate == 0; })) {
    return std::nullopt;
  }
  return kHalfScale - static_cast<std::int32_t>(kData.read() & kFullScale);
}

std::optional<std::uint32_t> Adc::read(Channel channel) const {
  kSequence.write(std::to_underlying(channel));
  kStatus.modify([](Status& status) { status.converted = 0; });
  kControl2.modify([](Control2& control) { control.start = 1; });
  if (!Step::until([] { return kStatus.read().converted == 1; })) {
    return std::nullopt;
  }
  const auto reading = static_cast<std::int32_t>(kData.read() & kFullScale);
  // At either end the input may be beyond what the converter can tell, so there is nothing to
  // correct.
  if (reading == 0 || reading == std::int32_t{kFullScale}) {
    return static_cast<std::uint32_t>(reading);
  }
  return static_cast<std::uint32_t>(
      std::clamp(reading + correction_, std::int32_t{0}, std::int32_t{kFullScale}));
}

}  // namespace dseg::chip
