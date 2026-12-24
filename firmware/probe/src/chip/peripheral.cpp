#include "chip/peripheral.hpp"

#include <array>
#include <cstddef>
#include <utility>

#include "chip/interrupt_lock.hpp"

namespace dseg::chip {
namespace {

struct BusRegisters {
  RawRegister enable;
  RawRegister reset;
};

/// Indexed by `Peripheral::Bus`.
constexpr std::array kBuses{
    BusRegisters{.enable = RawRegister{0x4002'1014}, .reset = RawRegister{0x4002'1028}},
    BusRegisters{.enable = RawRegister{0x4002'101C}, .reset = RawRegister{0x4002'1010}},
    BusRegisters{.enable = RawRegister{0x4002'1018}, .reset = RawRegister{0x4002'100C}},
};

}  // namespace

void Peripheral::enable() const {
  const InterruptLock lock;
  const RawRegister& clocks = kBuses[std::to_underlying(bus_)].enable;
  clocks.write(clocks.read() | mask_);
  // The clock starts a few cycles after the write; reading back makes sure that it has.
  static_cast<void>(clocks.read());
}

void Peripheral::disable() const {
  const InterruptLock lock;
  const RawRegister& clocks = kBuses[std::to_underlying(bus_)].enable;
  clocks.write(clocks.read() & ~mask_);
}

void Peripheral::reset() const {
  const InterruptLock lock;
  const RawRegister& resets = kBuses[std::to_underlying(bus_)].reset;
  resets.write(resets.read() | mask_);
  resets.write(resets.read() & ~mask_);
}

}  // namespace dseg::chip
