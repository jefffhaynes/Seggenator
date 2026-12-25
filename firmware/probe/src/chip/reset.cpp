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
  std::uint32_t reserved_31 : 1;
};

constexpr Register<Flags> kFlags{0x4002'1024};

/// Of the interrupt controller.
struct Configuration {
  std::uint32_t others : 7;
  std::uint32_t reset_chip : 1;
  std::uint32_t reserved_8 : 8;
  std::uint32_t key : 16;
};

constexpr Register<Configuration> kConfiguration{0xE000'E048};
/// What `key` has to be for `reset_chip` to count.
constexpr std::uint32_t kKey = 0xBEEF;

}  // namespace

void Reset::restart_chip() {
  kConfiguration.write({.others = 0, .reset_chip = 1, .reserved_8 = 0, .key = kKey});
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
