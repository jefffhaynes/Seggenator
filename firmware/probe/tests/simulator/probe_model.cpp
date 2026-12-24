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
constexpr std::uint32_t kUart4 = 0x4000'4C00;
constexpr std::uint32_t kPinRemap = 0x4001'0000;
constexpr std::uint32_t kFirstPort = 0x4001'0800;
constexpr std::uint32_t kLastPort = 0x4001'1400;
constexpr std::uint32_t kSpi1 = 0x4001'3000;
constexpr std::uint32_t kAdc1 = 0x4001'2400;
constexpr std::uint32_t kUsart1 = 0x4001'3800;
constexpr std::uint32_t kDma1 = 0x4002'0000;
constexpr std::uint32_t kDma2 = 0x4002'0400;
constexpr std::uint32_t kClockController = 0x4002'1000;
constexpr std::uint32_t kInterruptConfiguration = 0xE000'E048;
constexpr std::uint32_t kInterruptEnables = 0xE000'E100;
constexpr std::uint32_t kCycleCounterControl = 0xE000'F000;
constexpr std::uint32_t kCycleCounter = 0xE000'F008;
constexpr std::uint32_t kUniqueId = 0x1FFF'F7E8;

// Offsets in the clock controller.
constexpr std::uint32_t kControl = 0x00;
constexpr std::uint32_t kConfiguration = 0x04;
constexpr std::uint32_t kResetStatus = 0x24;

constexpr std::uint32_t kResetFlagsClear = 1U << 24;
constexpr std::uint32_t kBackupWritable = 1U << 8;

constexpr std::uint64_t kLongestUnfed =
    std::uint64_t{chip::ClockTree::kHclkHz} * chip::Watchdog::kLongestSilence.count() / 1'000;

}  // namespace

ProbeModel::ProbeModel(Target* target, SwdTarget* swd, JtagTarget* jtag)
    : target_{target},
      swd_{swd},
      jtag_{jtag},
      peripherals_{{
          {.block = kDma1, .bus = kAhb, .bit = 0, .name = "DMA1", .registers = serial_.dma1()},
          {.block = kDma2, .bus = kAhb, .bit = 1, .name = "DMA2", .registers = serial_.dma2()},
          {.block = kUart4, .bus = kApb1, .bit = 19, .name = "UART4", .registers = serial_.port()},
          {.block = kPinRemap,
           .bus = kApb2,
           .bit = 0,
           .name = "pin remap",
           .registers = serial_.remap()},
          {.block = kAdc1, .bus = kApb2, .bit = 9, .name = "ADC1", .registers = analog_},
          {.block = kUsart1,
           .bus = kApb2,
           .bit = 14,
           .name = "USART1",
           .registers = serial_.trace()},
      }} {
  constexpr double kUsualMillivolts = 3'300;
  analog_.set_target_supply(target == nullptr ? 0 : kUsualMillivolts, now_);
}

RegisterBlock* ProbeModel::find_peripheral(std::uint32_t block) const {
  const auto* const found = std::ranges::find(peripherals_, block, &Peripheral::block);
  if (found == peripherals_.end()) {
    return nullptr;
  }
  require_clock(found->bus.clocks, found->bit, found->name);
  return &found->registers;
}

std::uint32_t ProbeModel::read(std::uint32_t address) {
  advance(kAccessCycles);
  if (address == kCycleCounter) {
    if (!cycle_counter_running_) {
      throw Failure{"the cycle counter was read before it was started"};
    }
    // Waiting for seconds would take as long here if every poll were simulated, so the longer
    // the program does nothing else, the further each poll moves time.
    constexpr std::uint32_t kLongestStep = 20'000;
    advance(std::min(idle_polls_++, kLongestStep));
    return static_cast<std::uint32_t>(now_);
  }
  idle_polls_ = 0;
  const std::uint32_t block = address & kBlockMask;
  const std::uint32_t offset = address & ~kBlockMask;

  if (block >= kFirstPort && block <= kLastPort) {
    const auto port = static_cast<Port>((block - kFirstPort) / 0x400);
    require_clock(kApb2.clocks, 2 + port, "GPIO port");
    constexpr std::uint32_t kInput = 0x08;
    return offset == kInput ? input_levels(port) : ports_.at(port).read(offset);
  }
  if (address >= kUniqueId && address < kUniqueId + 12) {
    return 0x0123'4567 + (0x1111'1111 * ((address - kUniqueId) / 4));
  }
  if (RegisterBlock* const peripheral = find_peripheral(block)) {
    return peripheral->read(offset, now_);
  }
  switch (block) {
    case kSpi1:
      require_clock(kApb2.clocks, 12, "SPI1");
      return spi1_.read(offset);
    case kSpi2:
      require_clock(kApb1.clocks, 14, "SPI2");
      return spi2_.read(offset);
    case kClockController:
      return read_clock_controller(offset);
    case kPower:
      require_clock(kApb1.clocks, 28, "power controller");
      return power_control_;
    case kBackup:
      require_clock(kApb1.clocks, 27, "backup registers");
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
    require_clock(kApb2.clocks, 2 + port, "GPIO port");
    ports_.at(port).write(offset, value);
    check_nets();
    if (!outputs(A, 7) || (outputs(B, 11) && ports_[B].latch(11))) {
      fighting_since_.reset();
    } else if (!fighting_since_) {
      fighting_since_ = now_;
    }
    update_clock();
    update_reset();
    analog_.set_outputs(outputs(B, 12) && ports_[B].latch(12), outputs(C, 8) && ports_[C].latch(8),
                        now_);
    return;
  }
  if (RegisterBlock* const peripheral = find_peripheral(block)) {
    peripheral->write(offset, value, now_);
    return;
  }
  if (address >= kInterruptEnables && address < kInterruptEnables + 16) {
    serial_.enable_interrupts((address - kInterruptEnables) / 4, value);
    return;
  }
  switch (block) {
    case kSpi1:
    case kSpi2:
      if (block == kSpi1) {
        require_clock(kApb2.clocks, 12, "SPI1");
      } else {
        require_clock(kApb1.clocks, 14, "SPI2");
      }
      if (offset == 0x0C && !masked_at_) {
        throw Failure{"the SPI was used with interrupts on, so its receive buffer could overrun"};
      }
      (block == kSpi1 ? spi1_ : spi2_).write(offset, value, now_);
      return;
    case kClockController:
      write_clock_controller(offset, value);
      return;
    case kPower:
      require_clock(kApb1.clocks, 28, "power controller");
      power_control_ = value;
      return;
    case kBackup:
      require_clock(kApb1.clocks, 27, "backup registers");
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

std::uint32_t ProbeModel::address_of(std::span<const std::uint8_t> memory) {
  return serial_.memory().address_of(memory);
}

std::uint32_t ProbeModel::writable_address_of(std::span<std::uint8_t> memory) {
  return serial_.memory().writable_address_of(memory);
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
  advance_serial_ports();
}

void ProbeModel::advance_serial_ports() {
  const auto listens = [this](Port port, unsigned pin) {
    return !outputs(port, pin) && ports_.at(port).mode(pin) != PinMode::Analog;
  };
  if (UartModel& trace = serial_.trace(); trace.due(now_)) {
    trace.advance(now_, {
                            .receives = serial_.remap().usart1_on_pa8() && listens(A, 8),
                            .sends = false,
                        });
  }
  if (UartModel& port = serial_.port(); port.due(now_)) {
    const bool towards_target = outputs(B, 10) && ports_[B].latch(10);
    port.advance(now_, {
                           .receives = listens(C, 11),
                           .sends = towards_target && ports_[C].mode(10) == PinMode::Alternate,
                       });
  }
  if (!masked_at_ && !handling_interrupts_ && serial_.interrupt_pending()) {
    handling_interrupts_ = true;
    serial_.handle_interrupts();
    handling_interrupts_ = false;
  }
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
  if (offset == kApb2.resets && (value & kSpi1Bit) != 0) {
    spi1_.reset();
  }
  if (offset == kApb1.resets && (value & kSpi2Bit) != 0) {
    spi2_.reset();
  }
  for (const Peripheral& peripheral : peripherals_) {
    if (offset == peripheral.bus.resets && ((value >> peripheral.bit) & 1) != 0) {
      peripheral.registers.reset();
    }
  }
  if (offset == kConfiguration) {
    analog_.set_clock_configuration(value);
  }
  clock_controller_.at(offset / 4) = value;
}

}  // namespace dseg::simulator
