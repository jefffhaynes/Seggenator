#include "chip/gpio.hpp"

#include "chip/interrupt_lock.hpp"

namespace dseg::chip {

void Port::configure(std::uint8_t pin, PinMode mode) const {
  const RawRegister& bank = pin < 8 ? low_ : high_;
  const std::uint32_t shift = 4U * (pin % 8U);
  const InterruptLock lock;
  bank.write((bank.read() & ~(0xFU << shift)) | (PinBank::field(mode) << shift));
}

void Pin::configure(PinMode mode) const {
  if (mode == PinMode::PullUp) {
    set_high();
  } else if (mode == PinMode::PullDown) {
    set_low();
  }
  port_.configure(number_, mode);
}

}  // namespace dseg::chip
