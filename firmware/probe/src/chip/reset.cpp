#include "chip/reset.hpp"

#include "chip/register.hpp"
#include "platform.hpp"

namespace dseg::chip {
namespace {

struct Flags {
  std::uint32_t slow_oscillator_on : 1;
  std::uint32_t slow_oscillator_ready : 1;
  std::uint32_t reserved_2 : 22;
  std::uint32_t clear : 1;
  std::uint32_t reserved_25 : 1;
  std::uint32_t pin : 1;
  std::uint32_t power_on : 1;
  std::uint32_t software : 1;
  std::uint32_t independent_watchdog : 1;
  std::uint32_t window_watchdog : 1;
  std::uint32_t low_power : 1;
};

constexpr Register<Flags> kFlags{0x4002'1024};

/// The interrupt controller's configuration register. The upper half has to hold this key for
/// the reset bit to count.
constexpr RawRegister kInterruptConfiguration{0xE000'E048};
constexpr std::uint32_t kKeyAndSystemReset = 0xBEEF'0080;

}  // namespace

void Reset::restart_chip() {
  kInterruptConfiguration.write(kKeyAndSystemReset);
  platform::Cpu::halt();
}

ResetCause Reset::take_cause() {
  const Flags flags = kFlags.read();
  kFlags.modify([](Flags& change) { change.clear = 1; });
  // Every kind of reset also pulls the reset pin low, so the pin's flag only counts alone.
  if (flags.power_on == 1) {
    return ResetCause::PowerOn;
  }
  if (flags.independent_watchdog == 1) {
    return ResetCause::Watchdog;
  }
  if (flags.software == 1) {
    return ResetCause::Software;
  }
  return flags.pin == 1 ? ResetCause::Pin : ResetCause::Other;
}

bool Reset::caused_by_program() {
  const Flags flags = kFlags.read();
  return flags.software == 1 || flags.independent_watchdog == 1 || flags.window_watchdog == 1;
}

}  // namespace dseg::chip
