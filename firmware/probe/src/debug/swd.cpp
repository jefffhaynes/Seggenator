#include "debug/swd.hpp"

#include <algorithm>

#include "board/pins.hpp"
#include "platform.hpp"

namespace dseg::debug {
namespace {

using board::Board;
using board::kDataOut;
using board::kSwdClock;
using board::kSwdDataIn;
using board::kSwdDataOut;
using chip::ClockTree;
using chip::kSpi1Bus;
using chip::PinBank;
using chip::PinMode;
using chip::Spi;

constexpr std::size_t kClockPin = 5;
constexpr std::size_t kDataInPin = 6;
constexpr std::size_t kDataOutPin = 7;

// Port A's lower half in each phase. The probe's output pin is an input whenever the target
// drives, with its pull-up on.
constexpr PinBank kBitsOut = Board::kPortALowIdle.with(kClockPin, PinMode::Output)
                                 .with(kDataInPin, PinMode::Floating)
                                 .with(kDataOutPin, PinMode::Output);
constexpr PinBank kBitsIn = kBitsOut.with(kDataOutPin, PinMode::PullUp);
constexpr PinBank kSpiOut =
    kBitsOut.with(kClockPin, PinMode::Alternate).with(kDataOutPin, PinMode::Alternate);
constexpr PinBank kSpiIn = kBitsIn.with(kClockPin, PinMode::Alternate);

/// The fastest clock at which data still arrives in time for SPI1's normal sampling point. The
/// way out and back through two translators and the target takes about 15 to 35 ns.
constexpr std::uint32_t kMaxNormalSamplingHz = 18'000'000;

constexpr unsigned kAckBits = 3;
constexpr unsigned kDataBits = 32;
constexpr unsigned kDataAndParityBits = 33;

}  // namespace

Swd::Swd(const SwdOptions& options, std::uint32_t hz) : options_{options} {
  kSwdClock.set_high();
  kSwdDataOut.set_high();
  board::kGpioA.configure_low(kBitsOut);
  kDataOut.set_high();
  set_clock(hz);
}

Swd::~Swd() { kSpi1Bus.stop(); }

std::uint32_t Swd::set_clock(std::uint32_t hz) {
  hz = std::clamp(hz, kMinHz, kMaxHz);
  if (hz >= kMinSpiHz) {
    Spi::Divider divider{1};
    while ((ClockTree::kPclk2Hz >> divider.exponent) > hz) {
      ++divider.exponent;
    }
    hz = ClockTree::kPclk2Hz >> divider.exponent;
    divider_ = divider;
  } else {
    divider_.reset();
  }

  // Besides the busy-wait, whose passes take about 3 core cycles, half a clock has about 6
  // cycles of pin accesses.
  constexpr std::uint32_t kPinCycles = 6;
  constexpr std::uint32_t kSpinCycles = 3;
  const std::uint32_t half_clock_cycles = ClockTree::kHclkHz / (2 * hz);
  half_clock_ = half_clock_cycles > kPinCycles ? (half_clock_cycles - kPinCycles) / kSpinCycles : 0;

  set_sampling(hz > kMaxNormalSamplingHz ? Spi::Sampling::Late : Spi::Sampling::Normal);
  return hz;
}

void Swd::set_sampling(Spi::Sampling sampling) {
  sampling_ = sampling;
  start_spi();
}

void Swd::start_spi() const {
  if (divider_) {
    kSpi1Bus.start(*divider_, sampling_);
  } else {
    kSpi1Bus.stop();
  }
}

void Swd::recover() const {
  kSpi1Bus.stop();
  start_spi();
  turn_to_probe(true);
}

Answer Swd::access(Request request, std::uint32_t data) const {
  const auto answer = transact(request, data);
  if (!answer) {
    recover();
    return {.ack = Ack::NoResponse};
  }
  return *answer;
}

auto Swd::transact(Request request, std::uint32_t data) const -> SpiResult<Answer> {
  constexpr std::uint32_t kAckOk = 0b001;
  constexpr std::uint32_t kAckWait = 0b010;
  constexpr std::uint32_t kAckFault = 0b100;

  if (const auto sent = send_bytes(header(request), 1); !sent) {
    return std::unexpected{sent.error()};
  }
  turn_to_target();
  skip_bits(options_.turnaround);
  switch (receive_bits(kAckBits)) {
    case kAckOk:
      return request.read() ? read_data() : write_data(data);
    case kAckWait:
      skip_data(request);
      return Answer{.ack = Ack::Wait};
    case kAckFault:
      skip_data(request);
      return Answer{.ack = Ack::Fault};
    default:
      // Nobody answered, or somebody answered nonsense and may be about to send data: let the
      // time of a data phase go by before driving the line again.
      skip_bits(kDataAndParityBits + options_.turnaround);
      turn_to_probe(true);
      return Answer{.ack = Ack::NoResponse};
  }
}

auto Swd::read_data() const -> SpiResult<Answer> {
  const auto value = receive_word();
  if (!value) {
    return std::unexpected{value.error()};
  }
  const bool parity_bit = receive_bit();
  skip_bits(options_.turnaround);
  turn_to_probe(false);
  idle();
  if (parity_bit != parity(*value)) {
    return Answer{.ack = Ack::ParityError};
  }
  return Answer{.ack = Ack::Ok, .value = *value};
}

auto Swd::write_data(std::uint32_t data) const -> SpiResult<Answer> {
  skip_bits(options_.turnaround);
  turn_to_probe(false);
  if (const auto sent = send_bytes(data, 4); !sent) {
    return std::unexpected{sent.error()};
  }
  send_bit(parity(data));
  idle();
  return Answer{.ack = Ack::Ok};
}

void Swd::skip_data(Request request) const {
  if (options_.always_data_phase && request.read()) {
    skip_bits(kDataAndParityBits);
  }
  skip_bits(options_.turnaround);
  turn_to_probe(false);
  if (options_.always_data_phase && !request.read()) {
    send_bits(0, kDataBits);
    send_bit(false);
  }
  kSwdDataOut.set_high();
}

void Swd::idle() const {
  for (unsigned cycle = 0; cycle < options_.idle_cycles; ++cycle) {
    send_bit(false);
  }
  kSwdDataOut.set_high();
}

void Swd::turn_to_target() {
  board::kGpioA.configure_low(kBitsIn);
  kDataOut.set_low();
}

void Swd::turn_to_probe(bool level) {
  // For the moment between the last two writes the pin and U5 both drive the net. R4 limits
  // that to a few milliamps.
  kSwdDataOut.set(level);
  board::kGpioA.configure_low(kBitsOut);
  kDataOut.set_high();
}

auto Swd::send_bytes(std::uint32_t word, unsigned count) const -> SpiResult<void> {
  if (!divider_) {
    send_bits(word, 8 * count);
    return {};
  }
  board::kGpioA.configure_low(kSpiOut);
  const auto echo = kSpi1Bus.exchange(word, count);
  board::kGpioA.configure_low(kBitsOut);
  if (!echo) {
    return std::unexpected{echo.error()};
  }
  return {};
}

auto Swd::receive_word() const -> SpiResult<std::uint32_t> {
  if (!divider_) {
    return receive_bits(kDataBits);
  }
  board::kGpioA.configure_low(kSpiIn);
  const auto word = kSpi1Bus.exchange(~0U, 4);
  board::kGpioA.configure_low(kBitsIn);
  return word;
}

void Swd::send_bit(bool bit) const {
  kSwdDataOut.set(bit);
  kSwdClock.set_low();
  platform::Cpu::spin(half_clock_);
  kSwdClock.set_high();
  platform::Cpu::spin(half_clock_);
}

bool Swd::receive_bit() const {
  kSwdClock.set_low();
  platform::Cpu::spin(half_clock_);
  const bool bit = kSwdDataIn.is_high();
  kSwdClock.set_high();
  platform::Cpu::spin(half_clock_);
  return bit;
}

void Swd::send_bits(std::uint32_t value, unsigned count) const {
  for (unsigned bit = 0; bit < count; ++bit) {
    send_bit(((value >> bit) & 1) != 0);
  }
}

std::uint32_t Swd::receive_bits(unsigned count) const {
  std::uint32_t value = 0;
  for (unsigned bit = 0; bit < count; ++bit) {
    const std::uint32_t level = receive_bit() ? 1 : 0;
    if (bit < kDataBits) {
      value |= level << bit;
    }
  }
  return value;
}

void Swd::send(std::span<const std::uint8_t> bits, std::size_t count) const {
  for (const std::uint8_t byte : bits.first(bytes_for(count))) {
    if (count >= 8) {
      if (!send_bytes(byte, 1)) {
        recover();
        return;
      }
      count -= 8;
    } else {
      send_bits(byte, static_cast<unsigned>(count));
    }
  }
}

void Swd::receive(std::span<std::uint8_t> bits, std::size_t count) const {
  turn_to_target();
  for (std::uint8_t& byte : bits.first(bytes_for(count))) {
    const auto wanted = static_cast<unsigned>(std::min<std::size_t>(count, 8));
    byte = static_cast<std::uint8_t>(receive_bits(wanted));
    count -= wanted;
  }
  turn_to_probe(true);
}

}  // namespace dseg::debug
