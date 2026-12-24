#pragma once

#include <optional>

namespace dseg::simulator {

/// What is on the other end of the SWD cable, seen at the pins.
class SwdTarget {
 public:
  SwdTarget() = default;
  SwdTarget(const SwdTarget&) = delete;
  SwdTarget& operator=(const SwdTarget&) = delete;
  virtual ~SwdTarget() = default;

  /// SWCLK rose with the probe driving SWDIO to `probe`, or not driving it.
  virtual void clock_rose(std::optional<bool> probe) = 0;

  /// The level the target drives SWDIO to after the last rising edge, if it drives it.
  [[nodiscard]] virtual std::optional<bool> driving() const = 0;

  /// The probe pulled nRESET low, or let go of it.
  virtual void reset_changed(bool /*asserted*/) {}
};

}  // namespace dseg::simulator
