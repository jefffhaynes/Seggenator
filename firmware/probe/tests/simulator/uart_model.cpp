#include "simulator/uart_model.hpp"

#include <algorithm>
#include <cmath>
#include <format>
#include <utility>

#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

constexpr std::uint32_t kStatus = 0x00;
constexpr std::uint32_t kRate = 0x08;
constexpr std::uint32_t kControl = 0x0C;
constexpr std::uint32_t kControl2 = 0x10;
constexpr std::uint32_t kControl3 = 0x14;

constexpr std::uint32_t kReceive = 1U << 2;
constexpr std::uint32_t kSend = 1U << 3;
constexpr std::uint32_t kOddParity = 1U << 9;
constexpr std::uint32_t kParity = 1U << 10;
constexpr std::uint32_t kNineBits = 1U << 12;
constexpr std::uint32_t kEnable = 1U << 13;

constexpr std::uint32_t kStopBits = 3U << 12;
constexpr std::uint32_t kTwoStopBits = 2U << 12;

constexpr std::uint32_t kReceiveByDma = 1U << 6;
constexpr std::uint32_t kSendByDma = 1U << 7;

constexpr std::uint32_t kOverrunFlag = 1U << 3;
constexpr std::uint32_t kReceivedFlag = 1U << 5;
constexpr std::uint32_t kSentFlag = 1U << 6;
constexpr std::uint32_t kEmptyFlag = 1U << 7;

}  // namespace

std::uint32_t UartModel::read(std::uint32_t offset, std::uint64_t /*now*/) {
  if (offset != kStatus) {
    throw Failure{std::format("read of UART register {:#x}", offset)};
  }
  overrun_seen_ = overrun_;
  sent_seen_ = sent_;
  std::uint32_t status = kEmptyFlag;
  status |= overrun_ ? kOverrunFlag : 0U;
  status |= received_ ? kReceivedFlag : 0U;
  status |= sent_ ? kSentFlag : 0U;
  return status;
}

void UartModel::write(std::uint32_t offset, std::uint32_t value, std::uint64_t now) {
  switch (offset) {
    case kStatus:
      // Of the flags that this model has, a 0 clears two.
      sent_ = sent_ && (value & kSentFlag) != 0;
      if ((value & kReceivedFlag) == 0) {
        received_.reset();
      }
      break;
    case kRate:
      if (value < 16 || value > 0xFFFF) {
        throw Failure{std::format("a UART was set to divide its clock by {}", value)};
      }
      if (leaving_) {
        // The receiver sees some of the bits at each rate.
        leaving_->byte = static_cast<std::uint8_t>(~leaving_->byte);
      }
      divider_ = value;
      break;
    case kControl:
      if ((value & ~(kReceive | kSend | kOddParity | kParity | kNineBits | kEnable)) != 0) {
        throw Failure{std::format("a UART was set up with control bits {:#x}", value)};
      }
      if (((value & kParity) != 0) != ((value & kNineBits) != 0)) {
        throw Failure{"a UART was set to other than 8 data bits"};
      }
      if ((value & kSend) != 0 && !wiring_.send_channel) {
        throw Failure{"a UART was set to send on a pin that has another use"};
      }
      if ((value & kEnable) != 0 && divider_ == 0) {
        throw Failure{"a UART was turned on without a rate"};
      }
      control_ = value;
      break;
    case kControl2:
      if (value != 0 && value != kTwoStopBits) {
        throw Failure{std::format("a UART was set up with control bits {:#x}", value)};
      }
      control2_ = value;
      break;
    case kControl3:
      if ((value & ~(kReceiveByDma | kSendByDma)) != 0) {
        throw Failure{std::format("a UART was set up with control bits {:#x}", value)};
      }
      control3_ = value;
      break;
    default:
      throw Failure{std::format("write to UART register {:#x}", offset)};
  }
  send_next(now);
}

void UartModel::reset() {
  divider_ = 0;
  control_ = 0;
  control2_ = 0;
  control3_ = 0;
  received_.reset();
  overrun_ = false;
  overrun_seen_ = false;
  leaving_.reset();
  waiting_.reset();
  sent_ = true;
  sent_seen_ = false;
}

void UartModel::advance(std::uint64_t now, const Pins& pins) {
  // A byte that nobody took when it came may have a taker by now.
  hand_over();
  while (!arriving_.empty() && arriving_.front().ends_at <= now) {
    if (pins.receives) {
      receive(arriving_.front());
    }
    arriving_.pop_front();
  }

  while (leaving_ && leaving_->ends_at <= now) {
    const std::uint64_t ended_at = leaving_->ends_at;
    if (pins.sends) {
      at_target_.push_back(*leaving_);
    }
    leaving_.reset();
    send_next(ended_at);
    sent_ = sent_ || !leaving_;
  }
  send_next(now);
}

void UartModel::target_sends(std::span<const std::uint8_t> bytes, const Format& format,
                             std::uint64_t now) {
  const std::uint64_t start = arriving_.empty() ? now : arriving_.back().ends_at;
  std::uint64_t bits = 0;
  for (const std::uint8_t byte : bytes) {
    bits += bits_per_byte(format);
    arriving_.push_back({
        .byte = byte,
        .hz = static_cast<double>(format.hz),
        .format = format,
        .ends_at = start + (bits * clocks_.core_hz() / format.hz),
    });
  }
}

std::vector<std::uint8_t> UartModel::take_sent(const Format& format) {
  std::vector<std::uint8_t> bytes;
  for (const Frame& frame : std::exchange(at_target_, {})) {
    if (frame.format.stop_bits < format.stop_bits) {
      throw Failure{"the target wants more time between two bytes than the probe leaves it"};
    }
    bytes.push_back(received_at(frame, format.hz, format.parity));
  }
  return bytes;
}

unsigned UartModel::bits_per_byte(const Format& format) {
  return 9 + (format.parity == Format::Parity::None ? 0U : 1U) + format.stop_bits;
}

std::uint8_t UartModel::received_at(const Frame& frame, double hz, Format::Parity parity) {
  // Over ten bits, the two clocks may drift apart by less than half a bit.
  constexpr double kTolerance = 0.04;
  const bool close = std::abs((frame.hz / hz) - 1) < kTolerance;
  // A real receiver takes a byte with the wrong parity, and only marks it.
  return close && parity == frame.format.parity ? frame.byte
                                                : static_cast<std::uint8_t>(~frame.byte);
}

void UartModel::receive(const Frame& frame) {
  if (!on(kReceive)) {
    return;
  }
  if (received_) {
    overrun_ = true;
    return;
  }
  received_ = received_at(frame, hz(), format().parity);
  hand_over();
}

void UartModel::hand_over() {
  if (received_ && (control3_ & kReceiveByDma) != 0 &&
      dma_.store(wiring_.receive_channel, wiring_.data_address, *received_)) {
    received_.reset();
    overrun_ = overrun_ && !overrun_seen_;
  }
}

bool UartModel::can_take_byte() const {
  return !waiting_ && on(kSend) && (control3_ & kSendByDma) != 0 &&
         dma_.has_byte(*wiring_.send_channel);
}

void UartModel::take_byte() {
  if (can_take_byte()) {
    waiting_ = dma_.fetch(*wiring_.send_channel, wiring_.data_address);
    // Writing data clears the flag only if the program has read it before.
    sent_ = sent_ && !std::exchange(sent_seen_, false);
  }
}

void UartModel::send_next(std::uint64_t now) {
  take_byte();
  if (leaving_ || !waiting_) {
    return;
  }
  const double cycles = clocks_.cycles(bits_per_byte(format()) / hz());
  leaving_ = Frame{
      .byte = *std::exchange(waiting_, std::nullopt),
      .hz = hz(),
      .format = format(),
      .ends_at = now + static_cast<std::uint64_t>(std::llround(cycles)),
  };
  take_byte();
}

bool UartModel::on(std::uint32_t control_bit) const {
  return (control_ & kEnable) != 0 && (control_ & control_bit) != 0;
}

double UartModel::hz() const {
  return static_cast<double>(clocks_.core_hz()) /
         static_cast<double>(clocks_.bus_cycles(wiring_.bus) * divider_);
}

auto UartModel::format() const -> Format {
  Format format{.hz = static_cast<std::uint32_t>(std::lround(hz()))};
  if ((control_ & kParity) != 0) {
    format.parity = (control_ & kOddParity) != 0 ? Format::Parity::Odd : Format::Parity::Even;
  }
  format.stop_bits = (control2_ & kStopBits) == kTwoStopBits ? 2 : 1;
  return format;
}

}  // namespace dseg::simulator
