#include "simulator/probe_model.hpp"

#include <algorithm>
#include <format>
#include <string_view>

#include "chip/clock_tree.hpp"
#include "chip/watchdog.hpp"
#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

using chip::PinMode;

/// A peripheral's registers: 1 KiB from its base address.
constexpr std::uint32_t kBlockMask = ~0x3FFU;

constexpr std::uint32_t kWatchdog = 0x4000'3000;
constexpr std::uint32_t kSpi2 = 0x4000'3800;
constexpr std::uint32_t kBackup = 0x4000'6C00;
constexpr std::uint32_t kPower = 0x4000'7000;
constexpr std::uint32_t kFirstPort = 0x4001'0800;
constexpr std::uint32_t kLastPort = 0x4001'1400;
constexpr std::uint32_t kSpi1 = 0x4001'3000;
constexpr std::uint32_t kClockController = 0x4002'1000;
constexpr std::uint32_t kFlashController = 0x4002'2000;
constexpr std::uint32_t kFlashStatus = 0x4002'200C;
constexpr std::uint32_t kChecksumUnit = 0x4002'3000;
constexpr std::uint32_t kFlash = 0x0800'0000;
constexpr std::uint32_t kOptionBytes = 0x1FFF'F800;
constexpr std::uint32_t kInterruptConfiguration = 0xE000'E048;
constexpr std::uint32_t kCycleCounterControl = 0xE000'F000;
constexpr std::uint32_t kCycleCounter = 0xE000'F008;
constexpr std::uint32_t kUniqueId = 0x1FFF'F7E8;

// Offsets in the clock controller.
constexpr std::uint32_t kControl = 0x00;
constexpr std::uint32_t kConfiguration = 0x04;
constexpr std::uint32_t kApb2Resets = 0x0C;
constexpr std::uint32_t kApb1Resets = 0x10;
constexpr std::uint32_t kAhbClocks = 0x14;
constexpr std::uint32_t kApb2Clocks = 0x18;
constexpr std::uint32_t kApb1Clocks = 0x1C;
constexpr std::uint32_t kResetStatus = 0x24;

constexpr std::uint32_t kResetFlagsClear = 1U << 24;
constexpr std::uint32_t kBackupWritable = 1U << 8;

constexpr std::uint64_t kLongestUnfed =
    std::uint64_t{chip::ClockTree::kHclkHz} * chip::Watchdog::kLongestSilence.count() / 1'000;

}  // namespace

ProbeModel::ProbeModel(const ProbeModel& before, ResetKind kind)
    : target_{before.target_},
      swd_{before.swd_},
      jtag_{before.jtag_},
      now_{before.now_},
      flash_{before.flash_},
      crystal_works_{before.crystal_works_},
      boot_button_held_{before.boot_button_held_} {
  flash_.reset();
  constexpr std::uint32_t kPinFlag = 1U << 26;
  constexpr std::uint32_t kPowerOnFlag = 1U << 27;
  constexpr std::uint32_t kSoftwareFlag = 1U << 28;
  constexpr std::uint32_t kWatchdogFlag = 1U << 29;
  if (kind == ResetKind::PowerOn) {
    reset_flags_ = kPinFlag | kPowerOnFlag;
    // Nobody promises that they read as zero.
    for (std::uint32_t slot = 0x04; slot <= 0x28; slot += 4) {
      backup_[slot] = 0x5A17 ^ slot;
    }
    return;
  }
  backup_ = before.backup_;
  // Flags stay until the program clears them.
  reset_flags_ = before.reset_flags_ | kPinFlag;
  if (kind == ResetKind::Software) {
    reset_flags_ |= kSoftwareFlag;
  } else if (kind == ResetKind::Watchdog) {
    reset_flags_ |= kWatchdogFlag;
  }
}

std::uint32_t ProbeModel::read(std::uint32_t address) {
  advance(kAccessCycles);
  if (address == kCycleCounter) {
    if (!cycle_counter_running_) {
      throw Failure{"the cycle counter was read before it was started"};
    }
    advance_idle();
    return static_cast<std::uint32_t>(now_);
  }
  if (address == kFlashStatus) {
    advance_idle();
    return flash_.read_register(address - kFlashController, now_);
  }
  idle_polls_ = 0;
  if (address < FlashModel::kSize) {
    if (flash_.busy(now_)) {
      throw Failure{"flash was read while its controller was busy"};
    }
    return flash_.read(address);
  }
  if (address >= kOptionBytes && address < kOptionBytes + 16) {
    return flash_.read_option(address - kOptionBytes);
  }
  const std::uint32_t block = address & kBlockMask;
  const std::uint32_t offset = address & ~kBlockMask;

  if (block >= kFirstPort && block <= kLastPort) {
    const auto port = static_cast<Port>((block - kFirstPort) / 0x400);
    require_clock(kApb2Clocks, 2 + port, "GPIO port");
    constexpr std::uint32_t kInput = 0x08;
    return offset == kInput ? input_levels(port) : ports_.at(port).read(offset);
  }
  if (address >= kUniqueId && address < kUniqueId + 12) {
    return 0x0123'4567 + (0x1111'1111 * ((address - kUniqueId) / 4));
  }
  switch (block) {
    case kSpi1:
      require_clock(kApb2Clocks, 12, "SPI1");
      return spi1_.read(offset);
    case kSpi2:
      require_clock(kApb1Clocks, 14, "SPI2");
      return spi2_.read(offset);
    case kClockController:
      return read_clock_controller(offset);
    case kFlashController:
      return flash_.read_register(offset, now_);
    case kChecksumUnit:
      require_clock(kAhbClocks, 6, "checksum unit");
      if (offset == 0) {
        return checksum_;
      }
      break;
    case kPower:
      require_clock(kApb1Clocks, 28, "power controller");
      return power_control_;
    case kBackup:
      require_clock(kApb1Clocks, 27, "backup registers");
      return backup_[offset];
    default:
      break;
  }
  throw Failure{std::format("read of unknown register {:#010x}", address)};
}

void ProbeModel::write(std::uint32_t address, std::uint32_t value) {
  advance(kAccessCycles);
  idle_polls_ = 0;
  const std::uint32_t block = address & kBlockMask;
  const std::uint32_t offset = address & ~kBlockMask;

  if (block >= kFirstPort && block <= kLastPort) {
    const auto port = static_cast<Port>((block - kFirstPort) / 0x400);
    require_clock(kApb2Clocks, 2 + port, "GPIO port");
    ports_.at(port).write(offset, value);
    check_nets();
    if (!outputs(A, 7) || (outputs(B, 11) && ports_[B].latch(11))) {
      fighting_since_.reset();
    } else if (!fighting_since_) {
      fighting_since_ = now_;
    }
    update_clock();
    update_reset();
    return;
  }
  if (address >= kFlash && address < kFlash + FlashModel::kSize) {
    flash_.write(address - kFlash, value, now_);
    return;
  }
  switch (block) {
    case kSpi1:
    case kSpi2:
      if (block == kSpi1) {
        require_clock(kApb2Clocks, 12, "SPI1");
      } else {
        require_clock(kApb1Clocks, 14, "SPI2");
      }
      if (offset == 0x0C && !masked_at_) {
        throw Failure{"the SPI was used with interrupts on, so its receive buffer could overrun"};
      }
      (block == kSpi1 ? spi1_ : spi2_).write(offset, value, now_);
      return;
    case kClockController:
      write_clock_controller(offset, value);
      return;
    case kFlashController: {
      constexpr std::uint32_t kControlRegister = 0x10;
      constexpr std::uint32_t kStarts = (1U << 6) | (1U << 21);
      if (offset == kControlRegister && (value & kStarts) != 0) {
        check_flash_conditions();
      }
      flash_.write_register(offset, value, now_);
      return;
    }
    case kChecksumUnit:
      require_clock(kAhbClocks, 6, "checksum unit");
      write_checksum_unit(offset, value);
      return;
    case kPower:
      require_clock(kApb1Clocks, 28, "power controller");
      power_control_ = value;
      return;
    case kBackup:
      require_clock(kApb1Clocks, 27, "backup registers");
      if ((power_control_ & kBackupWritable) == 0) {
        throw Failure{"the backup registers were written while protected"};
      }
      backup_[offset] = value & 0xFFFF;
      return;
    case kWatchdog:
      if (offset == 0) {
        constexpr std::uint32_t kFeed = 0xAAAA;
        constexpr std::uint32_t kStart = 0xCCCC;
        if (value == kStart || (value == kFeed && fed_at_)) {
          feed_watchdog();
        }
        watchdog_key_ = value;
      } else if (constexpr std::uint32_t kUnlock = 0x5555; watchdog_key_ != kUnlock) {
        throw Failure{"the watchdog was configured while locked"};
      }
      return;
    default:
      break;
  }
  switch (address) {
    case kCycleCounterControl:
      cycle_counter_running_ = (value & 0b101) == 0b101;
      return;
    case kInterruptConfiguration:
      reset_requested_ = value == 0xBEEF'0080;
      return;
    default:
      throw Failure{std::format("write to unknown register {:#010x}", address)};
  }
}

void ProbeModel::write_half(std::uint32_t address, std::uint16_t value) {
  advance(kAccessCycles);
  idle_polls_ = 0;
  if (address < kOptionBytes || address >= kOptionBytes + 16) {
    throw Failure{std::format("a half-word written to {:#010x}", address)};
  }
  check_flash_conditions();
  flash_.write_option(address - kOptionBytes, value, now_);
}

void ProbeModel::write_checksum_unit(std::uint32_t offset, std::uint32_t value) {
  constexpr std::uint32_t kUnitControl = 0x08;
  if (offset == kUnitControl) {
    checksum_ = 0xFFFF'FFFF;
    return;
  }
  if (offset != 0) {
    throw Failure{std::format("write to checksum register {:#x}", offset)};
  }
  constexpr std::uint32_t kPolynomial = 0x04C1'1DB7;
  constexpr std::uint32_t kTopBit = 1U << 31;
  checksum_ ^= value;
  for (unsigned bit = 0; bit < 32; ++bit) {
    checksum_ = (checksum_ << 1) ^ ((checksum_ & kTopBit) != 0 ? kPolynomial : 0U);
  }
}

void ProbeModel::check_flash_conditions() const {
  if (!masked_at_) {
    throw Failure{"flash was changed with interrupts on"};
  }
  if ((clock_controller_[kControl / 4] & 1U) == 0) {
    throw Failure{"flash was changed with the internal oscillator off"};
  }
  // The internal oscillator, or the crystal times what the PLL makes of it. Flash runs at half of
  // that, and stands 60 MHz.
  constexpr std::uint32_t kPllSelected = 2;
  constexpr std::uint32_t kCrystalMegahertz = 12;
  constexpr std::uint32_t kHighestMegahertz = 120;
  const std::uint32_t configuration = clock_controller_[kConfiguration / 4];
  const std::uint32_t multiplier = ((configuration >> 18) & 0xF) + 2;
  if ((configuration & 0b11) == kPllSelected &&
      multiplier * kCrystalMegahertz > kHighestMegahertz) {
    throw Failure{"flash was changed with the core at more than 120 MHz"};
  }
}

void ProbeModel::jump(std::uint32_t address) {
  if (!masked_at_) {
    throw Failure{"the firmware left for another program with interrupts on"};
  }
  throw ProgramStarted{address};
}

bool ProbeModel::as_after_reset() const {
  return clock_controller_ == kClockControllerReset && power_control_ == 0 && !fed_at_ &&
         !cycle_counter_running_ &&
         std::ranges::all_of(ports_, [](const GpioModel& port) { return port == GpioModel{}; });
}

void ProbeModel::spin(std::uint32_t iterations) {
  advance(std::uint64_t{kSpinCycles} * iterations);
}

void ProbeModel::set_interrupts_masked(bool masked) {
  if (masked) {
    if (!masked_at_) {
      masked_at_ = now_;
    }
  } else if (masked_at_) {
    longest_masked_ = std::max(longest_masked_, now_ - *masked_at_);
    masked_at_.reset();
  }
}

void ProbeModel::halt() {
  if (!reset_requested_) {
    throw Failure{"the firmware stopped without resetting the chip"};
  }
  throw ChipReset{};
}

void ProbeModel::advance(std::uint64_t cycles) {
  const std::uint64_t end = now_ + cycles;
  while (true) {
    const std::uint64_t due1 = spi1_.next_event().value_or(end + 1);
    const std::uint64_t due2 = spi2_.next_event().value_or(end + 1);
    if (std::min(due1, due2) > end) {
      break;
    }
    now_ = std::max(now_, std::min(due1, due2));
    if (due1 <= due2) {
      spi1_.step(data_net());
    } else {
      spi2_.step(jtag_out_net());
    }
    update_clock();
  }
  now_ = end;
  if (fed_at_ && now_ - *fed_at_ > kLongestUnfed) {
    throw Failure{"the watchdog was not fed in time"};
  }
  // Turning the line round takes a write or two during which both drive it.
  constexpr std::uint64_t kLongestFight = 20;
  if (fighting_since_ && now_ - *fighting_since_ > kLongestFight) {
    throw Failure{"PA7 kept driving SWDIO against U5"};
  }
}

void ProbeModel::advance_idle() {
  // Waiting for seconds would take as long here if every poll were simulated, so the longer the
  // program does nothing else, the further each poll moves time.
  constexpr std::uint32_t kLongestStep = 20'000;
  advance(std::min(idle_polls_++, kLongestStep));
}

void ProbeModel::feed_watchdog() {
  if (fed_at_) {
    longest_unfed_ = std::max(longest_unfed_, now_ - *fed_at_);
  }
  fed_at_ = now_;
}

bool ProbeModel::outputs(Port port, unsigned pin) const {
  const PinMode mode = ports_.at(port).mode(pin);
  return mode == PinMode::Output || mode == PinMode::Alternate;
}

void ProbeModel::check_nets() const {
  const auto forbid = [this](bool condition, Port port, unsigned pin, std::string_view why) {
    if (condition && outputs(port, pin)) {
      throw Failure{
          std::format("P{}{} is an output while {}", static_cast<char>('A' + port), pin, why)};
    }
  };
  const bool towards_target = outputs(B, 10) && ports_[B].latch(10);

  forbid(!towards_target, A, 5, "U4 drives SWCLK from the target's side");
  forbid(!towards_target, B, 13, "U4 drives SWCLK from the target's side");
  forbid(!towards_target, B, 15, "U6 drives TDI from the target's side");
  forbid(!towards_target, C, 10, "U6 drives TDI from the target's side");
  forbid(!towards_target, D, 2, "U9 drives nTRST from the target's side");
  forbid(outputs(A, 5), B, 13, "PA5 drives the same net");
  forbid(outputs(B, 15), C, 10, "PB15 drives the same net");
  forbid(true, A, 1, "the target's supply is on it");
  forbid(true, A, 4, "the target's supply is on it");
  forbid(true, A, 6, "U5 may drive it");
  forbid(true, A, 8, "U7 drives it");
  forbid(true, C, 9, "U7 drives it");
  forbid(true, B, 14, "U7 drives it");
  forbid(true, C, 11, "U8 drives it");
  forbid(true, C, 2, "it senses the target's reset");
  forbid(true, C, 3, "the BOOT button grounds it");
}

bool ProbeModel::output_level(Port port, unsigned pin, bool spi_level) const {
  return ports_.at(port).mode(pin) == PinMode::Alternate ? spi_level : ports_.at(port).latch(pin);
}

bool ProbeModel::clock_net() const {
  if ((ports_[A].mode(5) == PinMode::Alternate && !spi1_.enabled()) ||
      (ports_[B].mode(13) == PinMode::Alternate && !spi2_.enabled())) {
    throw Failure{"the clock line was handed to an SPI that is off"};
  }
  if (outputs(B, 13)) {
    return output_level(B, 13, spi2_.clock_level());
  }
  if (outputs(A, 5)) {
    return output_level(A, 5, spi1_.clock_level());
  }
  return ports_[A].mode(5) != PinMode::PullDown;
}

bool ProbeModel::jtag_in_net() const {
  return !outputs(B, 15) || output_level(B, 15, spi2_.output_level());
}

bool ProbeModel::jtag_out_net() const {
  return now_ < data_changes_at_ ? previous_jtag_out_ : jtag_out_;
}

std::optional<bool> ProbeModel::probe_drives_data() const {
  if (!outputs(B, 11) || !ports_[B].latch(11)) {
    return std::nullopt;
  }
  return data_net();
}

bool ProbeModel::data_net() const {
  const bool towards_target = outputs(B, 11) && ports_[B].latch(11);
  if (!towards_target) {
    // U5 drives the net and wins against the output pin, which has a resistor in series.
    // SWDIO has a pull-up, so it is high when nobody drives it.
    if (swd_ == nullptr) {
      return true;
    }
    return (now_ < data_changes_at_ ? previous_data_ : swd_->driving()).value_or(true);
  }
  return !outputs(A, 7) || output_level(A, 7, spi1_.output_level());
}

void ProbeModel::update_clock() {
  const bool towards_target = outputs(B, 10) && ports_[B].latch(10);
  // The cable's own pull-up holds the line when the probe does not drive it.
  const bool level = !towards_target || clock_net();
  if (level == target_clock_) {
    return;
  }
  target_clock_ = level;
  if (level) {
    ++target_clocks_;
  }
  // A target changes SWDIO on the rising edge, but TDO on the falling one.
  if (level && swd_ != nullptr) {
    previous_data_ = swd_->driving();
    swd_->clock_rose(probe_drives_data());
    data_changes_at_ = now_ + round_trip_;
  }
  if (level && jtag_ != nullptr) {
    jtag_->clock_rose(probe_drives_data().value_or(true), !towards_target || jtag_in_net());
  }
  if (!level && jtag_ != nullptr) {
    previous_jtag_out_ = jtag_out_;
    jtag_out_ = jtag_->data_out();
    data_changes_at_ = now_ + round_trip_;
  }
}

void ProbeModel::update_reset() {
  const bool asserted = outputs(C, 8) && ports_[C].latch(8);
  if (asserted == target_reset_) {
    return;
  }
  target_reset_ = asserted;
  if (target_ != nullptr) {
    target_->reset_changed(asserted);
  }
}

std::uint32_t ProbeModel::input_levels(Port port) const {
  std::uint32_t levels = 0;
  for (unsigned pin = 0; pin < 16; ++pin) {
    levels |= pin_level(port, pin) ? 1U << pin : 0U;
  }
  return levels;
}

bool ProbeModel::pin_level(unsigned port, unsigned pin) const {
  if ((port == A && pin == 5) || (port == B && pin == 13)) {
    return clock_net();
  }
  if (port == A && (pin == 6 || pin == 7)) {
    return data_net();
  }
  if (port == C && pin == 3 && boot_button_held_) {
    return false;
  }
  if (port == B && pin == 14) {
    return jtag_out_net();
  }
  if (port == B && pin == 15) {
    return jtag_in_net();
  }
  switch (pin_mode(port, pin)) {
    case PinMode::Analog:
    case PinMode::PullDown:
      return false;
    case PinMode::Output:
      return ports_.at(port).latch(pin);
    default:
      return true;
  }
}

PinMode ProbeModel::pin_mode(unsigned port, unsigned pin) const {
  return ports_.at(port).mode(pin);
}

bool ProbeModel::drives_target() const {
  const auto high = [this](Port port, unsigned pin) {
    return outputs(port, pin) && ports_.at(port).latch(pin);
  };
  return high(B, 10) || high(B, 11) || high(B, 12) || high(C, 8);
}

bool ProbeModel::clocked(std::uint32_t bus_register, unsigned bit) const {
  return ((clock_controller_.at(bus_register / 4) >> bit) & 1) != 0;
}

void ProbeModel::require_clock(std::uint32_t bus_register, unsigned bit, const char* name) const {
  if (!clocked(bus_register, bit)) {
    throw Failure{std::format("a register of the {} was used while its clock was off", name)};
  }
}

std::uint32_t ProbeModel::read_clock_controller(std::uint32_t offset) const {
  std::uint32_t value = clock_controller_.at(offset / 4);
  switch (offset) {
    case kControl:
      // Each oscillator's ready flag is next to its switch.
      if ((value & (1U << 16)) != 0 && crystal_works_) {
        value |= 1U << 17;
      }
      if ((value & (1U << 24)) != 0) {
        value |= 1U << 25;
      }
      return value;
    case kConfiguration:
      // The source in use follows the source asked for.
      return (value & ~0b1100U) | ((value & 0b11U) << 2);
    case kResetStatus:
      return reset_flags_;
    default:
      return value;
  }
}

void ProbeModel::write_clock_controller(std::uint32_t offset, std::uint32_t value) {
  if (offset == kResetStatus) {
    if ((value & kResetFlagsClear) != 0) {
      reset_flags_ = 0;
    }
    return;
  }
  constexpr std::uint32_t kSpi1Bit = 1U << 12;
  constexpr std::uint32_t kSpi2Bit = 1U << 14;
  if (offset == kApb2Resets && (value & kSpi1Bit) != 0) {
    spi1_.reset();
  }
  if (offset == kApb1Resets && (value & kSpi2Bit) != 0) {
    spi2_.reset();
  }
  for (unsigned port = 0; offset == kApb2Resets && port < ports_.size(); ++port) {
    if (((value >> (2 + port)) & 1) != 0) {
      ports_.at(port) = GpioModel{};
    }
  }
  clock_controller_.at(offset / 4) = value;
}

}  // namespace dseg::simulator
