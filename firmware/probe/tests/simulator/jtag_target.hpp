#pragma once

#include "simulator/target.hpp"

namespace dseg::simulator {

/// A target that speaks JTAG, seen at the pins.
class JtagTarget : public Target {
 public:
  /// TCK rose with TMS and TDI at these levels.
  virtual void clock_rose(bool mode_select, bool data) = 0;

  /// The level that TDO takes if TCK falls now.
  [[nodiscard]] virtual bool data_out() const = 0;
};

}  // namespace dseg::simulator
