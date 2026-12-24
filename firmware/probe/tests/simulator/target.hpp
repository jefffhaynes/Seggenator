#pragma once

namespace dseg::simulator {

/// What is on the other end of the debug cable, whichever wire it speaks.
class Target {
 public:
  Target() = default;
  Target(const Target&) = delete;
  Target& operator=(const Target&) = delete;
  virtual ~Target() = default;

  /// The probe pulled nRESET low, or let go of it.
  virtual void reset_changed(bool /*asserted*/) {}
};

}  // namespace dseg::simulator
