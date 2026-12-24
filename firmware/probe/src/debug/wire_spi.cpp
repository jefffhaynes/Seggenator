#include "debug/wire_spi.hpp"

#include <utility>

namespace dseg::debug {

WireSpi::WireSpi(const chip::Spi& spi, const WireClock::Source& source, std::uint32_t hz)
    : spi_{spi}, source_{source}, clock_{source, hz}, late_sampling_{clock_.fastest()} {
  start();
}

void WireSpi::set_clock(std::uint32_t hz) {
  clock_ = WireClock{source_, hz};
  // The way out and back through two translators and the target takes about 15 to 35 ns. At the
  // fastest clock, the normal sampling point leaves less time for it than that.
  late_sampling_ = clock_.fastest();
  start();
}

bool WireSpi::set_late_sampling(bool late) {
  if (late && !clock_.fastest()) {
    return false;
  }
  late_sampling_ = late;
  start();
  return true;
}

std::uint32_t WireSpi::exchange(std::uint32_t out, unsigned count) {
  constexpr std::uint32_t kAllOnes = ~0U;
  if (failed_) {
    return kAllOnes;
  }
  const auto in = spi_.exchange(out, count);
  failed_ = !in.has_value();
  return in.value_or(kAllOnes);
}

bool WireSpi::recover() {
  if (!std::exchange(failed_, false)) {
    return false;
  }
  spi_.stop();
  start();
  return true;
}

void WireSpi::start() {
  const auto divider = clock_.divider();
  if (!divider) {
    spi_.stop();
  } else if (late_sampling_) {
    spi_.start_late();
  } else {
    spi_.start(*divider);
  }
}

}  // namespace dseg::debug
