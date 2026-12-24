#include "simulator/clock_model.hpp"

#include <format>
#include <limits>

#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

constexpr std::uint32_t kControl = 0x00;
constexpr std::uint32_t kConfiguration = 0x04;
constexpr std::uint32_t kAhbClocks = 0x14;
constexpr std::uint32_t kApb2Clocks = 0x18;
constexpr std::uint32_t kApb1Clocks = 0x1C;
constexpr std::uint32_t kConfiguration2 = 0x2C;

constexpr std::uint32_t kInternalOn = 1U << 0;
constexpr std::uint32_t kCrystalOn = 1U << 16;
constexpr std::uint32_t kCrystalReady = 1U << 17;
constexpr std::uint32_t kPllOn = 1U << 24;
constexpr std::uint32_t kPllReady = 1U << 25;
/// The other two PLLs, which the board has no use for.
constexpr std::uint32_t kOtherPllsOn = (1U << 26) | (1U << 28);

/// The PLL's source, the lowest bit of the crystal's divider in front of it, and its factor.
constexpr std::uint32_t kPllSettings = 0x003F'0000;
constexpr std::uint32_t kCrystalHalved = 1U << 17;
/// The crystal's divider in the second register, and which clock it divides.
constexpr std::uint32_t kPllSettings2 = 0x0001'000F;
/// The source of the USB PHY's own PLL, its divider and the frequency that it expects.
constexpr std::uint32_t kUsbPhySettings = 0x3F00'0000;

constexpr std::uint32_t kSourceInternal = 0;
constexpr std::uint32_t kSourceCrystal = 1;
constexpr std::uint32_t kSourcePll = 2;

/// The crystal on the board.
constexpr std::uint32_t kCrystalHz = 12'000'000;
constexpr std::uint32_t kHighestCoreHz = 144'000'000;

// The longest that the datasheet has for each.
constexpr double kCrystalStart = 4e-3;
constexpr double kPllLock = 200e-6;

/// The divider between the core's clock and a bus's.
class Prescaler {
 public:
  explicit constexpr Prescaler(std::uint32_t bits) : bits_{bits} {}

  [[nodiscard]] constexpr std::uint32_t divider() const {
    return bits_ < 0b100 ? 1U : 2U << (bits_ & 0b11);
  }

 private:
  std::uint32_t bits_;
};

}  // namespace

std::uint32_t ClockModel::read(std::uint32_t offset, std::uint64_t now) {
  switch_core(now);
  std::uint32_t value = registers_.at(offset / 4);
  if (offset == kControl) {
    value |= crystal_ready_at_ && now >= *crystal_ready_at_ ? kCrystalReady : 0U;
    value |= pll_ready_at_ && now >= *pll_ready_at_ ? kPllReady : 0U;
  } else if (offset == kConfiguration) {
    value |= source_ << 2;
  }
  return value;
}

void ClockModel::write(std::uint32_t offset, std::uint32_t value, std::uint64_t now) {
  const std::uint32_t before = registers_.at(offset / 4);
  // The bits for what is ready and what is in use only tell; writing them does nothing.
  constexpr std::uint32_t kInternalReady = 1U << 1;
  constexpr std::uint32_t kSourceInUse = 0b1100;
  if (offset == kControl) {
    value = (value & ~(kCrystalReady | kPllReady)) | kInternalReady;
  } else if (offset == kConfiguration) {
    value &= ~kSourceInUse;
  }
  registers_.at(offset / 4) = value;
  check_change(offset, before);

  if (offset == kControl) {
    switch_oscillators(now);
  } else if (offset == kConfiguration) {
    // The two registers share a bit.
    registers_[kConfiguration2 / 4] =
        (registers_[kConfiguration2 / 4] & ~1U) | ((value & kCrystalHalved) != 0 ? 1U : 0U);
  } else if (offset == kConfiguration2) {
    registers_[kConfiguration / 4] = (registers_[kConfiguration / 4] & ~kCrystalHalved) |
                                     ((value & 1U) != 0 ? kCrystalHalved : 0U);
  }
  switch_core(now);
}

void ClockModel::check_change(std::uint32_t offset, std::uint32_t before) const {
  const std::uint32_t changed = before ^ registers_.at(offset / 4);
  if (pll_ready_at_ && ((offset == kConfiguration && (changed & kPllSettings) != 0) ||
                        (offset == kConfiguration2 && (changed & kPllSettings2) != 0))) {
    throw Failure{"the PLL was set up while it was on"};
  }
  constexpr std::uint32_t kUsbPhyPllOn = 1U << 30;
  if (offset == kConfiguration2 && (before & kUsbPhyPllOn) != 0 &&
      (changed & kUsbPhySettings) != 0) {
    throw Failure{"the USB PHY's PLL was set up while it was on"};
  }
}

void ClockModel::switch_oscillators(std::uint64_t now) {
  const std::uint32_t control = registers_[kControl / 4];
  if ((control & kOtherPllsOn) != 0) {
    throw Failure{"a PLL was turned on that the board has no use for"};
  }
  const auto after = [this, now](double seconds, bool works) {
    return works ? now + static_cast<std::uint64_t>(cycles(seconds))
                 : std::numeric_limits<std::uint64_t>::max();
  };
  if ((control & kCrystalOn) == 0) {
    crystal_ready_at_.reset();
  } else if (!crystal_ready_at_) {
    crystal_ready_at_ = after(kCrystalStart, crystal_works_);
  }
  if ((control & kPllOn) == 0) {
    pll_ready_at_.reset();
  } else if (!pll_ready_at_) {
    const bool from_crystal = field(kConfiguration, 16, 1) == 1;
    const bool crystal_ready = crystal_ready_at_ && now >= *crystal_ready_at_;
    if (from_crystal && !crystal_ready) {
      throw Failure{"the PLL was turned on before the crystal was ready"};
    }
    pll_ready_at_ = after(kPllLock, pll_works_);
  }
}

void ClockModel::switch_core(std::uint64_t now) {
  const std::uint32_t wanted = field(kConfiguration, 0, 2);
  const auto ready = [now](const std::optional<std::uint64_t>& at) { return at && now >= *at; };
  if (wanted == kSourceInternal || (wanted == kSourceCrystal && ready(crystal_ready_at_)) ||
      (wanted == kSourcePll && ready(pll_ready_at_))) {
    source_ = wanted;
  }
  const std::uint32_t hz = [this] {
    switch (source_) {
      case kSourceCrystal:
        return kCrystalHz;
      case kSourcePll:
        return pll_hz();
      default:
        return kInternalHz;
    }
  }();
  // The dividers go on with 64 after 16.
  const std::uint32_t bits = field(kConfiguration, 4, 4);
  const std::uint32_t shift = bits < 0b1000 ? 0 : (bits & 0b111) + 1;
  core_hz_ = hz >> (shift > 4 ? shift + 1 : shift);
  if (core_hz_ > kHighestCoreHz) {
    throw Failure{std::format("the core was clocked at {} Hz", core_hz_)};
  }
}

std::uint32_t ClockModel::pll_input_hz() const {
  if (field(kConfiguration, 16, 1) == 0) {
    // The internal oscillator goes in halved unless a bit elsewhere says otherwise.
    return kInternalHz / 2;
  }
  if (field(kConfiguration2, 16, 1) != 0) {
    throw Failure{"the PLL was fed from another PLL, which is off"};
  }
  return kCrystalHz / (field(kConfiguration2, 0, 4) + 1);
}

std::uint32_t ClockModel::pll_hz() const {
  // Twice the factors of this kind of chip, because one of them is 6.5.
  constexpr std::array<std::uint32_t, 16> kDoubled{36, 6,  8,  10, 12, 14, 16, 18,
                                                   20, 22, 24, 26, 28, 13, 30, 32};
  return pll_input_hz() / 2 * kDoubled.at(field(kConfiguration, 18, 4));
}

std::uint32_t ClockModel::bus_cycles(Bus bus) const {
  switch (bus) {
    case Bus::Apb1:
      return Prescaler{field(kConfiguration, 8, 3)}.divider();
    case Bus::Apb2:
      return Prescaler{field(kConfiguration, 11, 3)}.divider();
    default:
      return 1;
  }
}

std::uint32_t ClockModel::timer_cycles(Bus bus) const {
  // A timer runs at its bus's clock, or at twice that if the bus divides the core's.
  const std::uint32_t divider = bus_cycles(bus);
  return divider == 1 ? 1 : divider / 2;
}

std::uint32_t ClockModel::adc_cycles() const {
  return bus_cycles(Bus::Apb2) * 2 * (field(kConfiguration, 14, 2) + 1);
}

bool ClockModel::internal_oscillator_on() const {
  return (registers_[kControl / 4] & kInternalOn) != 0;
}

bool ClockModel::feeds(Bus bus, unsigned bit) const {
  switch (bus) {
    case Bus::Apb1:
      return field(kApb1Clocks, bit, 1) == 1;
    case Bus::Apb2:
      return field(kApb2Clocks, bit, 1) == 1;
    default:
      return field(kAhbClocks, bit, 1) == 1;
  }
}

void ClockModel::require_usb() const {
  constexpr unsigned kUsbController = 11;
  if (!feeds(Bus::Ahb, kUsbController)) {
    throw Failure{"the USB controller was used while its clock was off"};
  }
  if (field(kConfiguration2, 30, 1) == 0) {
    throw Failure{"the USB controller was used while its PHY's PLL was off"};
  }
  // The internal oscillator is not exact enough for USB.
  if (field(kConfiguration2, 27, 1) != 0 || !crystal_ready_at_) {
    throw Failure{"the USB PHY's PLL does not run from the crystal"};
  }
  // The PLL has to be told what goes in.
  constexpr std::array<std::uint32_t, 4> kExpectedHz{3'000'000, 4'000'000, 8'000'000, 5'000'000};
  const std::uint32_t input_hz = kCrystalHz / (field(kConfiguration2, 24, 3) + 1);
  const std::uint32_t expected_hz = kExpectedHz.at(field(kConfiguration2, 28, 2));
  if (input_hz != expected_hz) {
    throw Failure{
        std::format("the USB PHY's PLL gets {} Hz and is set for {} Hz", input_hz, expected_hz)};
  }
}

std::uint32_t ClockModel::field(std::uint32_t offset, unsigned lowest, unsigned count) const {
  return (registers_.at(offset / 4) >> lowest) & ((1U << count) - 1);
}

}  // namespace dseg::simulator
