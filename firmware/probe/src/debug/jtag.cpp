#include "debug/jtag.hpp"

#include <algorithm>

#include "board/pins.hpp"
#include "chip/spi.hpp"
#include "platform.hpp"

namespace dseg::debug {
namespace {

using board::Board;
using board::kJtagClock;
using board::kJtagDataIn;
using board::kJtagDataOut;
using chip::PinBank;
using chip::PinMode;

/// TMS goes out on the pin that sends SWD's data.
constexpr chip::Pin kModeSelect = board::kSwdDataOut;

// Port A's lower half: TMS is an output. SPI1's clock pin stays an input, as SPI2 drives its net.
constexpr PinBank kPortALow = Board::kPortALowIdle.with(kModeSelect, PinMode::Output);

// Port B's upper half, while bits are bit-banged and while SPI2 has the pins.
constexpr PinBank kBits =
    Board::kPortBHighIdle.with(kJtagClock, PinMode::Output).with(kJtagDataOut, PinMode::Output);
constexpr PinBank kSpi = Board::kPortBHighIdle.with(kJtagClock, PinMode::Alternate)
                             .with(kJtagDataOut, PinMode::Alternate);

constexpr unsigned kWordBits = 32;
constexpr std::uint32_t kAllOnes = ~0U;

// Paths through the TAP states as levels of TMS, lowest bit first. Accesses start and end in
// Run-Test/Idle.
struct Path {
  std::uint32_t levels;
  unsigned count;
};

constexpr Path kIdleToShiftInstruction{.levels = 0b0011, .count = 4};
constexpr Path kIdleToShiftData{.levels = 0b001, .count = 3};
/// From Exit1, where a scan's last bit leads, through the update state.
constexpr Path kExitToIdle{.levels = 0b01, .count = 2};
/// From anywhere, through Test-Logic-Reset.
constexpr Path kResetToIdle{.levels = 0b01'1111, .count = 6};

// Instructions of an Arm JTAG-DP whose instruction register has 8 bits. One with 4 bits takes the
// lower halves.
constexpr std::uint8_t kAbort = 0b1111'1000;
constexpr std::uint8_t kDebugPortAccess = 0b1111'1010;
constexpr std::uint8_t kAccessPortAccess = 0b1111'1011;

}  // namespace

Jtag::Jtag(const JtagChain& chain, std::uint8_t idle_cycles, std::uint32_t hz)
    : chain_{chain}, idle_cycles_{idle_cycles}, spi_{chip::kSpi2Bus, kSource, hz} {
  kModeSelect.set_high();
  kJtagClock.set_high();
  kJtagDataOut.set_high();
  kBits.apply();
  kPortALow.apply();
  board::kDataOut.set_high();
}

std::uint32_t Jtag::set_clock(std::uint32_t hz) {
  spi_.set_clock(hz);
  return spi_.clock().hz();
}

void Jtag::set_chain(const JtagChain& chain) {
  chain_ = chain;
  forget_instruction();
}

bool Jtag::select(std::size_t device) {
  forget_instruction();
  return chain_.select(device);
}

Answer Jtag::access(Request request, std::uint32_t data) {
  constexpr unsigned kHeaderBits = 3;
  constexpr unsigned kAccessBits = kHeaderBits + kWordBits;
  constexpr std::uint32_t kAckMask = 0b111;
  constexpr std::uint32_t kAckDone = 0b010;
  constexpr std::uint32_t kAckWait = 0b001;

  const std::uint8_t instruction = instruction_for(request);
  load_instruction(instruction);

  // From the lowest bit: RnW, A2, A3, then the data. In front of them go the bits of the devices
  // nearer TDO, which leave the chain first.
  const unsigned before = chain_.devices_before();
  const std::uint64_t header = std::uint32_t{request.wire_bits()} >> 1;
  const std::uint64_t bits = ((std::uint64_t{data} << kHeaderBits) | header) << before;
  move(kIdleToShiftData.levels, kIdleToShiftData.count);
  const std::uint64_t answer =
      shift(bits, before + kAccessBits + chain_.devices_after(), true) >> before;
  move(kExitToIdle.levels, kExitToIdle.count);
  for (unsigned cycle = 0; cycle < idle_cycles_; ++cycle) {
    static_cast<void>(clock_bit(false, true));
  }

  if (spi_.recover()) {
    return {.ack = Ack::NoResponse};
  }
  if (instruction == kAbort) {
    // An abort always goes through, and the scan that carries it has no acknowledge.
    return {.ack = Ack::Ok};
  }
  switch (static_cast<std::uint32_t>(answer) & kAckMask) {
    case kAckDone:
      return {.ack = Ack::Ok, .value = static_cast<std::uint32_t>(answer >> kHeaderBits)};
    case kAckWait:
      return {.ack = Ack::Wait};
    default:
      return {.ack = Ack::NoResponse};
  }
}

std::optional<std::uint32_t> Jtag::read_idcode() {
  // A reset selects IDCODE, or BYPASS in a device that has none.
  move(kResetToIdle.levels, kResetToIdle.count);
  forget_instruction();
  move(kIdleToShiftData.levels, kIdleToShiftData.count);
  // The devices nearer TDO have not been put in BYPASS, so each one with an IDCODE shifts out
  // 32 bits of it. Its lowest bit is 1, and the single bit of a device in BYPASS is 0.
  for (unsigned device = 0; device < chain_.devices_before(); ++device) {
    if (shift(0, 1, false) == 1) {
      shift(0, kWordBits - 1, false);
    }
  }
  const auto idcode = static_cast<std::uint32_t>(shift(0, kWordBits, true));
  move(kExitToIdle.levels, kExitToIdle.count);
  if (spi_.recover()) {
    return std::nullopt;
  }
  return idcode;
}

void Jtag::set_pins(PinSet levels, PinSet chosen) {
  if (chosen.has(PinSet::kClock)) {
    kJtagClock.set(levels.has(PinSet::kClock));
  }
  if (chosen.has(PinSet::kData)) {
    kModeSelect.set(levels.has(PinSet::kData));
  }
  if (chosen.has(PinSet::kJtagDataOut)) {
    kJtagDataOut.set(levels.has(PinSet::kJtagDataOut));
  }
  if (chosen.has(PinSet::kJtagReset)) {
    board::kJtagReset.set(levels.has(PinSet::kJtagReset));
  }
}

void Jtag::send(std::span<const std::uint8_t> levels, std::size_t count) {
  forget_instruction();
  for (const std::uint8_t byte : levels) {
    const auto wanted = static_cast<unsigned>(std::min<std::size_t>(count, 8));
    move(byte, wanted);
    count -= wanted;
  }
}

bool Jtag::exchange(bool tms, std::span<const std::uint8_t> tdi, std::span<std::uint8_t> tdo,
                    std::size_t count) {
  constexpr std::size_t kWordBytes = 4;
  forget_instruction();
  while (count > 0) {
    const auto wanted = static_cast<unsigned>(std::min<std::size_t>(count, kWordBits));
    std::uint32_t out = 0;
    unsigned position = 0;
    for (const std::uint8_t byte : tdi.first(std::min(tdi.size(), kWordBytes))) {
      out |= std::uint32_t{byte} << position;
      position += 8;
    }
    std::uint32_t in = clock_word(tms, out, wanted);
    for (std::uint8_t& byte : tdo.first(std::min(tdo.size(), kWordBytes))) {
      byte = static_cast<std::uint8_t>(in);
      in >>= 8;
    }
    tdi = tdi.subspan(std::min(tdi.size(), kWordBytes));
    tdo = tdo.subspan(std::min(tdo.size(), kWordBytes));
    count -= wanted;
  }
  return !spi_.recover();
}

std::uint32_t Jtag::clock_word(bool tms, std::uint32_t tdi, unsigned count) {
  std::uint32_t tdo = 0;
  unsigned done = 0;
  if (const unsigned bytes = count / 8; bytes > 0 && spi_ready()) {
    kModeSelect.set(tms);
    tdo = clock_bytes(tdi, bytes);
    done = 8 * bytes;
  }
  for (; done < count; ++done) {
    tdo |= (clock_bit(tms, ((tdi >> done) & 1) != 0) ? 1U : 0U) << done;
  }
  return tdo;
}

bool Jtag::spi_ready() const { return spi_.usable() && kJtagClock.set_to_high(); }

std::uint32_t Jtag::clock_bytes(std::uint32_t tdi, unsigned bytes) {
  kSpi.apply();
  const std::uint32_t tdo = spi_.exchange(tdi, bytes);
  kBits.apply();
  return tdo;
}

bool Jtag::clock_bit(bool tms, bool tdi) {
  kModeSelect.set(tms);
  kJtagDataOut.set(tdi);
  kJtagClock.set_low();
  platform::Cpu::spin(spi_.clock().answer_time());
  const bool tdo = kJtagDataIn.is_high();
  kJtagClock.set_high();
  platform::Cpu::spin(spi_.clock().half_period());
  return tdo;
}

void Jtag::move(std::uint32_t tms, unsigned count) {
  for (; count > 0; --count) {
    static_cast<void>(clock_bit((tms & 1) != 0, true));
    tms >>= 1;
  }
}

std::uint64_t Jtag::shift(std::uint64_t bits, unsigned count, bool last) {
  std::uint64_t out = 0;
  unsigned position = 0;
  // All but the final bit, which may need TMS high.
  unsigned left = last ? count - 1 : count;
  while (left > 0) {
    const unsigned wanted = std::min(left, kWordBits);
    out |= std::uint64_t{clock_word(false, static_cast<std::uint32_t>(bits), wanted)} << position;
    bits >>= wanted;
    position += wanted;
    left -= wanted;
  }
  if (last) {
    out |= std::uint64_t{clock_bit(true, (bits & 1) != 0) ? 1U : 0U} << position;
  }
  return out;
}

void Jtag::shift_ones(unsigned count, bool last) {
  while (count > 0) {
    const unsigned wanted = std::min(count, kWordBits);
    count -= wanted;
    shift(kAllOnes, wanted, last && count == 0);
  }
}

std::uint8_t Jtag::instruction_for(Request request) {
  if (request.access_port()) {
    return kAccessPortAccess;
  }
  // ABORT shares its address with IDCODE in SWD, but has an instruction of its own here.
  return request.wire_bits() == Request::write_abort().wire_bits() ? kAbort : kDebugPortAccess;
}

void Jtag::load_instruction(std::uint8_t instruction) {
  if (instruction_ == instruction) {
    return;
  }
  const unsigned after = chain_.instruction_bits_after();
  move(kIdleToShiftInstruction.levels, kIdleToShiftInstruction.count);
  shift_ones(chain_.instruction_bits_before(), false);
  shift(instruction, chain_.instruction_length(), after == 0);
  shift_ones(after, true);
  move(kExitToIdle.levels, kExitToIdle.count);
  instruction_ = instruction;
}

}  // namespace dseg::debug
