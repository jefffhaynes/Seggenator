#pragma once

#include <optional>

#include "simulator/target.hpp"

namespace dseg::simulator {

/// A target that speaks SWD, seen at the pins.
class SwdTarget : public Target {
 public:
  /// SWCLK rose with the probe driving SWDIO to `probe`, or not driving it.
  virtual void clock_rose(std::optional<bool> probe) = 0;

  /// The level the target drives SWDIO to after the last rising edge, if it drives it.
  [[nodiscard]] virtual std::optional<bool> driving() const = 0;
};

}  // namespace dseg::simulator
