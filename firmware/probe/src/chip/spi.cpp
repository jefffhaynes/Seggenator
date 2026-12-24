#include "chip/spi.hpp"

#include <algorithm>

#include "chip/bounded_poll.hpp"
#include "chip/interrupt_lock.hpp"

namespace dseg::chip {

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
  control_.write(control);
  high_speed_.write({.sample_late = sampling == Sampling::Late ? 1U : 0U, .others = 0});
  control.enable = 1;
  control_.write(control);
}

void Spi::stop() const { peripheral_.reset(); }

bool Spi::wait_until(std::predicate<Status> auto ready) const {
  // A byte at the slowest clock takes 8,192 core cycles, and a poll at least a few, so a working
  // peripheral is always done well before the count runs out. Counting polls instead of reading
  // a clock keeps the loop short enough for 36 MHz, where a byte lasts 32 core cycles.
  return BoundedPoll<20'000>::until([&] { return ready(status_.read()); });
}

std::optional<std::uint32_t> Spi::exchange(std::uint32_t out, unsigned count) const {
  const unsigned bytes = std::min(count, kMaxExchange);
  const InterruptLock lock;
  std::uint32_t in = 0;
  data_.write(out & 0xFF);
  for (unsigned byte = 0; byte < bytes; ++byte) {
    if (byte + 1 < bytes) {
      if (!wait_until([](Status status) { return status.transmit_empty == 1; })) {
        return std::nullopt;
      }
      data_.write((out >> (8 * (byte + 1))) & 0xFF);
    }
    if (!wait_until([](Status status) { return status.receive_ready == 1; })) {
      return std::nullopt;
    }
    in |= (data_.read() & 0xFF) << (8 * byte);
  }
  if (!wait_until([](Status status) { return status.busy == 0; })) {
    return std::nullopt;
  }
  return in;
}

}  // namespace dseg::chip
