#pragma once

#include <cstdint>
#include <deque>

namespace dseg::simulator {

/// A line that the target drives, as the probe's chip sees it: each change gets there some time
/// after it was made. Times are in core clock cycles, and may lie between two of them.
class DelayedLine {
 public:
  /// The line gets to `level` at `arrival`, which is no earlier than any other change's.
  void change(bool level, double arrival);

  [[nodiscard]] bool level(double now) const;

  /// What a flip-flop makes of the line that needs it to be steady from `from` until `until`. If
  /// it is not, nobody can tell, so every other such sample is high.
  [[nodiscard]] bool sample(double from, double until);

 private:
  struct Change {
    bool level;
    double arrival;
  };

  /// The level before all changes in the list, which is high because of the line's pull-up.
  bool before_ = true;
  std::deque<Change> changes_;
  bool last_guess_ = false;
};

}  // namespace dseg::simulator
