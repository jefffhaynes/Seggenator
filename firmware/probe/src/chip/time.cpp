#include "chip/time.hpp"

namespace dseg::chip {
namespace {

struct Control {
  std::uint32_t enable : 1;
  std::uint32_t interrupt_enable : 1;
  std::uint32_t at_core_clock : 1;
  std::uint32_t reload : 1;
  std::uint32_t count_down : 1;
  std::uint32_t restart : 1;
  std::uint32_t reserved_6 : 25;
  std::uint32_t software_interrupt : 1;
};

constexpr Register<Control> kControl{0xE000'F000};

}  // namespace

void CycleClock::start() {
  kControl.write({
      .enable = 1,
      .interrupt_enable = 0,
      .at_core_clock = 1,
      .reload = 0,
      .count_down = 0,
      .restart = 0,
      .reserved_6 = 0,
      .software_interrupt = 0,
  });
}

void CycleClock::wait(duration time) {
  const Deadline deadline{time};
  while (!deadline.expired()) {
  }
}

}  // namespace dseg::chip
