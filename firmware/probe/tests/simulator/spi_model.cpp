#include "simulator/spi_model.hpp"

#include <format>

#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

constexpr std::uint32_t kControl = 0x00;
constexpr std::uint32_t kStatus = 0x08;
constexpr std::uint32_t kData = 0x0C;
constexpr std::uint32_t kHighSpeed = 0x24;

/// Mode 3, master, low bit first, chip select in software: the bits that must be set whenever
/// the peripheral is on, whatever its clock.
constexpr std::uint32_t kExpectedMode = 0b11'1000'0111;
constexpr std::uint32_t kDividerMask = 0b111 << 3;

}  // namespace

std::uint32_t SpiModel::read(std::uint32_t offset) {
  switch (offset) {
    case kControl:
      return control_;
    case kStatus: {
      if (broken_) {
        return 0;
      }
      std::uint32_t status = 0;
      status |= received_ ? 0x01U : 0U;
      status |= waiting_ ? 0U : 0x02U;
      status |= shifting_ ? 0x80U : 0U;
      return status;
    }
    case kData: {
      const std::uint8_t byte = received_.value_or(0);
      received_.reset();
      return byte;
    }
    default:
      throw Failure{std::format("read of SPI register {:#x}", offset)};
  }
}

void SpiModel::write(std::uint32_t offset, std::uint32_t value, std::uint64_t now) {
  switch (offset) {
    case kControl:
      if (enabled() && (value & kEnable) != 0 && value != control_) {
        throw Failure{"the SPI clock was changed while the peripheral was on"};
      }
      if ((value & kEnable) != 0 && (value & ~(kEnable | kDividerMask)) != kExpectedMode) {
        throw Failure{std::format("the SPI was turned on in the wrong mode, {:#x}", value)};
      }
      if ((value & kEnable) != 0 &&
          (clocks_->bus_cycles(bus_) << ((value & kDividerMask) >> 3)) < 2) {
        throw Failure{"the SPI's clock is faster than the 50 MHz that its pins are made for"};
      }
      if ((value & kEnable) != 0 && samples_late() && (value & kDividerMask) != 0) {
        throw Failure{"the SPI samples late at a clock where not every lot of the chip does"};
      }
      if (shifting_ && !broken_) {
        throw Failure{"the SPI was reconfigured in the middle of a byte"};
      }
      control_ = value;
      break;
    case kData:
      if (!enabled()) {
        throw Failure{"data was written to an SPI that is off"};
      }
      if (waiting_) {
        throw Failure{"the SPI's transmit buffer was overwritten"};
      }
      if (shifting_) {
        waiting_ = static_cast<std::uint8_t>(value);
      } else {
        start_byte(static_cast<std::uint8_t>(value), now);
      }
      break;
    case kHighSpeed:
      if (enabled()) {
        throw Failure{"the SPI's sampling point was changed while the peripheral was on"};
      }
      high_speed_ = value;
      break;
    default:
      throw Failure{std::format("write to SPI register {:#x}", offset)};
  }
}

void SpiModel::reset() {
  const bool broken = broken_ && cure_ == Cure::None;
  *this = SpiModel{*clocks_, bus_};
  broken_ = broken;
}

std::optional<std::uint64_t> SpiModel::next_event() const {
  if (!shifting_ || broken_) {
    return std::nullopt;
  }
  return next_at_;
}

SpiModel::Event SpiModel::step(bool input) {
  const auto sample = [&] {
    shift_in_ = static_cast<std::uint8_t>((std::uint32_t{shift_in_} >> 1) | (input ? 0x80U : 0U));
  };

  const Event event = next_;
  switch (event) {
    case Event::ClockFell:
      clock_ = false;
      output_ = ((std::uint32_t{shift_out_} >> bit_) & 1) != 0;
      next_ = Event::ClockRose;
      next_at_ += half_clock();
      break;
    case Event::ClockRose:
      // The target only sees the edge after this, so `input` is still the bit before it.
      clock_ = true;
      if (!samples_late()) {
        sample();
      }
      next_ = Event::Sampled;
      next_at_ += half_clock();
      break;
    case Event::Sampled:
      // Half a clock after the rising edge, just before the next falling edge.
      if (samples_late()) {
        sample();
      }
      ++bit_;
      next_ = Event::ClockFell;
      if (bit_ == 8) {
        finish_byte();
      }
      break;
  }
  return event;
}

void SpiModel::start_byte(std::uint8_t byte, std::uint64_t at) {
  shifting_ = true;
  shift_out_ = byte;
  bit_ = 0;
  next_ = Event::ClockFell;
  next_at_ = at;
}

void SpiModel::finish_byte() {
  if (received_) {
    throw Failure{"the SPI's receive buffer overran"};
  }
  received_ = shift_in_;
  shifting_ = false;
  if (waiting_) {
    const std::uint8_t byte = *waiting_;
    waiting_.reset();
    start_byte(byte, next_at_);
  }
}

std::uint64_t SpiModel::half_clock() const {
  // The divider goes from 2 to 256.
  return std::uint64_t{clocks_->bus_cycles(bus_)} << ((control_ & kDividerMask) >> 3);
}

}  // namespace dseg::simulator
