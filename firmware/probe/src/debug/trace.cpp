#include "debug/trace.hpp"

#include "chip/pin_remap.hpp"

namespace dseg::debug {

using chip::kUsart1Port;

std::optional<std::uint32_t> Trace::set_rate(std::uint32_t hz) {
  if (hz < kUsart1Port.min_hz() || hz > kUsart1Port.max_hz()) {
    return std::nullopt;
  }
  rate_ = kUsart1Port.closest_rate(hz);
  if (running_) {
    kUsart1Port.set_rate(rate_);
  }
  return rate_.hz();
}

void Trace::start() {
  stop();
  chip::PinRemap::use_usart1_second_pins();
  ring_.start(kUsart1Port.data_address());
  kUsart1Port.start(rate_, chip::Uart::Direction::Receive);
  running_ = true;
}

void Trace::stop() {
  if (running_) {
    ring_.stop();
    kUsart1Port.stop();
    running_ = false;
  }
}

void Trace::reset() {
  stop();
  ring_.clear();
  transport_ = Transport::None;
}

bool Trace::take_overrun() {
  const bool ring_overrun = ring_.take_overrun();
  return (running_ && kUsart1Port.overrun()) || ring_overrun;
}

}  // namespace dseg::debug
