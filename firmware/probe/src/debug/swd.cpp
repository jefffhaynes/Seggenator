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
using chip::PinBank;
using chip::PinMode;

// Port A's lower half in each phase. The probe's output pin is an input whenever the target
// drives, with its pull-up on.
constexpr PinBank kBitsOut = Board::kPortALowIdle.with(kSwdClock, PinMode::Output)
                                 .with(kSwdDataIn, PinMode::Floating)
                                 .with(kSwdDataOut, PinMode::Output);
constexpr PinBank kBitsIn = kBitsOut.with(kSwdDataOut, PinMode::PullUp);
constexpr PinBank kSpiOut =
    kBitsOut.with(kSwdClock, PinMode::Alternate).with(kSwdDataOut, PinMode::Alternate);
constexpr PinBank kSpiIn = kBitsIn.with(kSwdClock, PinMode::Alternate);

constexpr unsigned kAckBits = 3;
constexpr unsigned kDataBits = 32;
constexpr unsigned kDataAndParityBits = 33;

}  // namespace

Swd::Swd(const SwdOptions& options, std::uint32_t hz)
    : options_{options}, spi_{chip::kSpi1Bus, kSource, hz} {
  kSwdClock.set_high();
  kSwdDataOut.set_high();
  kBitsOut.apply();
  kDataOut.set_high();
}

std::uint32_t Swd::set_clock(std::uint32_t hz) {
  spi_.set_clock(hz);
  return spi_.clock().hz();
}

bool Swd::set_late_sampling(bool late) { return spi_.set_late_sampling(late); }

bool Swd::spi_ready() const { return spi_.usable() && kSwdClock.set_to_high(); }

void Swd::recover() {
  if (spi_.recover()) {
    turn_to_probe(true);
  }
}

Answer Swd::access(Request request, std::uint32_t data) {
  const Answer answer = transact(request, data);
  recover();
  return answer;
}

Answer Swd::transact(Request request, std::uint32_t data) {
  constexpr std::uint32_t kAckOk = 0b001;
  constexpr std::uint32_t kAckWait = 0b010;
  constexpr std::uint32_t kAckFault = 0b100;

  // If the SPI fails, nobody knows where the target is in the transaction, so nothing more is sent.
  send_bytes(header(request), 1);
  if (spi_.failed()) {
    return {.ack = Ack::NoResponse};
  }
  turn_to_target();
  skip_bits(options_.turnaround);
  switch (receive_bits(kAckBits)) {
    case kAckOk:
      return request.read() ? read_data() : write_data(data);
    case kAckWait:
      skip_data(request);
      return {.ack = Ack::Wait};
    case kAckFault:
      skip_data(request);
      return {.ack = Ack::Fault};
    default:
      // Nobody answered, or somebody answered nonsense and may be about to send data: let the
      // time of a data phase go by before driving the line again.
      skip_bits(kDataAndParityBits + options_.turnaround);
      turn_to_probe(true);
      return {.ack = Ack::NoResponse};
  }
}

Answer Swd::read_data() {
  const std::uint32_t value = receive_word();
  if (spi_.failed()) {
    // However far the SPI got: the target has to be done sending before the probe drives the line
    // again.
    skip_bits(kDataAndParityBits + options_.turnaround);
    return {.ack = Ack::NoResponse};
  }
  const bool parity_bit = receive_bit();
  skip_bits(options_.turnaround);
  turn_to_probe(false);
  idle();
  if (parity_bit != parity(value)) {
    return {.ack = Ack::ParityError};
  }
  return {.ack = Ack::Ok, .value = value};
}

Answer Swd::write_data(std::uint32_t data) {
  skip_bits(options_.turnaround);
  turn_to_probe(false);
  send_bytes(data, 4);
  if (spi_.failed()) {
    return {.ack = Ack::NoResponse};
  }
  send_bit(parity(data));
  idle();
  return {.ack = Ack::Ok};
}

void Swd::skip_data(Request request) {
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

void Swd::idle() {
  for (unsigned cycle = 0; cycle < options_.idle_cycles; ++cycle) {
    send_bit(false);
  }
  kSwdDataOut.set_high();
}

void Swd::turn_to_target() {
  kBitsIn.apply();
  kDataOut.set_low();
}

void Swd::turn_to_probe(bool level) {
  // For the moment between the last two writes the pin and U5 both drive the net. R4 limits
  // that to a few milliamps.
  kSwdDataOut.set(level);
  kBitsOut.apply();
  kDataOut.set_high();
}

void Swd::send_bytes(std::uint32_t word, unsigned count) {
  if (!spi_ready()) {
    send_bits(word, 8 * count);
    return;
  }
  kSpiOut.apply();
  static_cast<void>(spi_.exchange(word, count));
  kBitsOut.apply();
}

std::uint32_t Swd::receive_word() {
  if (!spi_ready()) {
    return receive_bits(kDataBits);
  }
  kSpiIn.apply();
  const std::uint32_t word = spi_.exchange(~0U, 4);
  kBitsIn.apply();
  return word;
}

void Swd::send_bit(bool bit) {
  kSwdDataOut.set(bit);
  kSwdClock.set_low();
  platform::Cpu::spin(spi_.clock().half_period());
  kSwdClock.set_high();
  platform::Cpu::spin(spi_.clock().half_period());
}

bool Swd::receive_bit() {
  kSwdClock.set_low();
  platform::Cpu::spin(spi_.clock().answer_time());
  const bool bit = kSwdDataIn.is_high();
  kSwdClock.set_high();
  platform::Cpu::spin(spi_.clock().half_period());
  return bit;
}

void Swd::send_bits(std::uint32_t value, unsigned count) {
  for (unsigned bit = 0; bit < count; ++bit) {
    send_bit(((value >> bit) & 1) != 0);
  }
}

std::uint32_t Swd::receive_bits(unsigned count) {
  std::uint32_t value = 0;
  for (unsigned bit = 0; bit < count; ++bit) {
    value |= (receive_bit() ? 1U : 0U) << bit;
  }
  return value;
}

void Swd::skip_bits(unsigned count) {
  for (; count > 0; --count) {
    kSwdClock.set_low();
    platform::Cpu::spin(spi_.clock().half_period());
    kSwdClock.set_high();
    platform::Cpu::spin(spi_.clock().half_period());
  }
}

void Swd::set_pins(PinSet levels, PinSet chosen) {
  if (chosen.has(PinSet::kClock)) {
    kSwdClock.set(levels.has(PinSet::kClock));
  }
  if (chosen.has(PinSet::kData)) {
    kSwdDataOut.set(levels.has(PinSet::kData));
  }
  if (chosen.has(PinSet::kJtagReset)) {
    board::kJtagReset.set(levels.has(PinSet::kJtagReset));
  }
}

void Swd::send(std::span<const std::uint8_t> bits, std::size_t count) {
  for (const std::uint8_t byte : bits.first(bytes_for(count))) {
    if (count >= 8) {
      send_bytes(byte, 1);
      if (spi_.failed()) {
        break;
      }
      count -= 8;
    } else {
      send_bits(byte, static_cast<unsigned>(count));
    }
  }
  recover();
}

void Swd::receive(std::span<std::uint8_t> bits, std::size_t count, NextDriver next) {
  turn_to_target();
  for (std::uint8_t& byte : bits.first(bytes_for(count))) {
    const auto wanted = static_cast<unsigned>(std::min<std::size_t>(count, 8));
    byte = static_cast<std::uint8_t>(receive_bits(wanted));
    count -= wanted;
  }
  if (next == NextDriver::Probe) {
    turn_to_probe(true);
  }
}

}  // namespace dseg::debug
