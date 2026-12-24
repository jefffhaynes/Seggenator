#include "chip/clock_tree.hpp"

#include "chip/bounded_poll.hpp"
#include "chip/register.hpp"

namespace dseg::chip {
namespace {

struct Control {
  std::uint32_t internal_on : 1;
  std::uint32_t internal_ready : 1;
  std::uint32_t reserved_2 : 1;
  std::uint32_t internal_trim : 5;
  std::uint32_t internal_calibration : 8;
  std::uint32_t crystal_on : 1;
  std::uint32_t crystal_ready : 1;
  std::uint32_t crystal_bypass : 1;
  std::uint32_t crystal_monitor : 1;
  std::uint32_t reserved_20 : 4;
  std::uint32_t pll_on : 1;
  std::uint32_t pll_ready : 1;
  std::uint32_t pll2_on : 1;
  std::uint32_t pll2_ready : 1;
  std::uint32_t pll3_on : 1;
  std::uint32_t pll3_ready : 1;
  std::uint32_t reserved_30 : 2;
};

struct Configuration {
  std::uint32_t system_source : 2;
  std::uint32_t system_source_active : 2;
  std::uint32_t hclk_divider : 4;
  std::uint32_t pclk1_divider : 3;
  std::uint32_t pclk2_divider : 3;
  std::uint32_t adc_divider : 2;
  std::uint32_t pll_from_crystal : 1;
  std::uint32_t pll_halve_crystal : 1;
  std::uint32_t pll_multiplier : 4;
  std::uint32_t usb_divider : 2;
  std::uint32_t clock_output : 4;
  std::uint32_t reserved_28 : 3;
  std::uint32_t adc_clock_adjust : 1;
};

struct Configuration2 {
  std::uint32_t crystal_divider : 4;
  std::uint32_t other_plls : 20;
  std::uint32_t usb_phy_divider : 3;
  std::uint32_t usb_phy_from_internal : 1;
  std::uint32_t usb_phy_reference : 2;
  std::uint32_t usb_phy_pll_on : 1;
  std::uint32_t usb_clock_from_phy : 1;
};

constexpr Register<Control> kControl{0x4002'1000};
constexpr Register<Configuration> kConfiguration{0x4002'1004};
constexpr Register<Configuration2> kConfiguration2{0x4002'102C};

constexpr std::uint32_t kSourcePll = 2;
constexpr std::uint32_t kPclkHalf = 0b100;
constexpr std::uint32_t kPclkQuarter = 0b101;
constexpr std::uint32_t kAdcSixth = 0b10;
constexpr std::uint32_t kPllTimes8 = 0b0110;
constexpr std::uint32_t kPllTimes12 = 0b1010;
constexpr std::uint32_t kUsbPhyThird = 2;
constexpr std::uint32_t kUsbPhyReference4MHz = 0b01;

/// A crystal that is going to start has long since done so when this gives up. The chip runs on
/// its internal 8 MHz oscillator here, so that is after a few tenths of a second, which the
/// watchdog allows.
using Oscillator = BoundedPoll<200'000>;

}  // namespace

std::expected<void, ClockError> ClockTree::start(Speed speed) {
  kControl.modify([](Control& control) { control.crystal_on = 1; });
  if (!Oscillator::until([] { return kControl.read().crystal_ready == 1; })) {
    return std::unexpected{ClockError::Crystal};
  }

  kConfiguration.modify([speed](Configuration& configuration) {
    configuration.hclk_divider = 0;
    configuration.pclk1_divider = kPclkQuarter;
    configuration.pclk2_divider = kPclkHalf;
    configuration.adc_divider = kAdcSixth;
    configuration.pll_from_crystal = 1;
    configuration.pll_halve_crystal = 0;
    configuration.pll_multiplier = speed == Speed::Full ? kPllTimes12 : kPllTimes8;
  });
  kConfiguration2.write({
      .crystal_divider = 0,
      .other_plls = 0,
      .usb_phy_divider = kUsbPhyThird,
      .usb_phy_from_internal = 0,
      .usb_phy_reference = kUsbPhyReference4MHz,
      .usb_phy_pll_on = 0,
      .usb_clock_from_phy = 1,
  });
  kConfiguration2.modify([](Configuration2& configuration) { configuration.usb_phy_pll_on = 1; });

  kControl.modify([](Control& control) { control.pll_on = 1; });
  if (!Oscillator::until([] { return kControl.read().pll_ready == 1; })) {
    return std::unexpected{ClockError::Pll};
  }

  kConfiguration.modify(
      [](Configuration& configuration) { configuration.system_source = kSourcePll; });
  if (!Oscillator::until([] { return kConfiguration.read().system_source_active == kSourcePll; })) {
    return std::unexpected{ClockError::Switch};
  }
  return {};
}

}  // namespace dseg::chip
