#include "chip/spi.hpp"

#include <algorithm>
#include <bit>
#include <utility>

#include "chip/bounded_poll.hpp"
#include "chip/interrupt_lock.hpp"

namespace dseg::chip {
namespace {

struct Control {
  std::uint32_t sample_on_second_edge : 1;
  std::uint32_t clock_idles_high : 1;
  std::uint32_t master : 1;
  std::uint32_t clock_divider : 3;
  std::uint32_t enable : 1;
  std::uint32_t low_bit_first : 1;
  std::uint32_t select_level : 1;
  std::uint32_t select_by_software : 1;
  std::uint32_t other_modes : 6;
  std::uint32_t reserved_16 : 16;
};

constexpr std::uint32_t kLateSampling = 1;

}  // namespace

void Spi::start(Divider divider, Sampling sampling) const {
  peripheral_.enable();
  Control control{
      .sample_on_second_edge = 1,
      .clock_idles_high = 1,
      .master = 1,
      .clock_divider = (divider.exponent - 1U) & 0b111U,
      .enable = 0,
      .low_bit_first = 1,
      .select_level = 1,
      .select_by_software = 1,
      .other_modes = 0,
      .reserved_16 = 0,
  };
  // The divider and the sampling point may only change while the peripheral is off.
  control_.write(std::bit_cast<std::uint32_t>(control));
  high_speed_.write(sampling == Sampling::Late ? kLateSampling : 0);
  control.enable = 1;
  control_.write(std::bit_cast<std::uint32_t>(control));
}

void Spi::stop() const { peripheral_.reset(); }

bool Spi::wait_for(Flag flag, bool level) const {
  // A byte at the slowest clock takes 4,096 core cycles, and a poll at least a few, so a working
  // peripheral is always done well before the count runs out. Counting polls instead of reading
  // a clock keeps the loop short enough for 36 MHz, where a byte lasts 32 core cycles.
  return BoundedPoll<20'000>::until(
      [&] { return ((status_.read() & std::to_underlying(flag)) != 0) == level; });
}

std::expected<std::uint32_t, SpiError> Spi::exchange(std::uint32_t out, unsigned count) const {
  const unsigned bytes = std::min(count, kMaxExchange);
  const InterruptLock lock;
  std::uint32_t in = 0;
  data_.write(out & 0xFF);
  for (unsigned byte = 0; byte < bytes; ++byte) {
    if (byte + 1 < bytes) {
      if (!wait_for(Flag::TransmitEmpty, true)) {
        return std::unexpected{SpiError::Timeout};
      }
      data_.write((out >> (8 * (byte + 1))) & 0xFF);
    }
    if (!wait_for(Flag::ReceiveReady, true)) {
      return std::unexpected{SpiError::Timeout};
    }
    in |= (data_.read() & 0xFF) << (8 * byte);
  }
  if (!wait_for(Flag::Busy, false)) {
    return std::unexpected{SpiError::Timeout};
  }
  return in;
}

}  // namespace dseg::chip
