#pragma once

#include <cstdint>
#include <optional>

#include "simulator/clock_model.hpp"

namespace dseg::simulator {

/// The independent watchdog. It bites as early as the datasheet allows for the settings that it
/// has been given: when its own rough oscillator runs as fast as it may.
class WatchdogModel {
 public:
  /// `clocks` has to outlive this object.
  explicit WatchdogModel(const ClockModel& clocks) : clocks_{clocks} {}

  void write(std::uint32_t offset, std::uint32_t value, std::uint64_t now);

  /// Throws if the program has gone without feeding it for too long.
  void check(std::uint64_t now) const;

  [[nodiscard]] bool running() const { return fed_at_.has_value(); }
  /// The longest time that it went without food, in core clock cycles.
  [[nodiscard]] std::uint64_t longest_unfed() const { return longest_unfed_; }

 private:
  void feed(std::uint64_t now);

  const ClockModel& clocks_;
  bool unlocked_ = false;
  std::uint32_t prescaler_ = 0;
  std::uint32_t reload_ = 0xFFF;
  std::optional<std::uint64_t> fed_at_;
  std::uint64_t longest_unfed_ = 0;
};

}  // namespace dseg::simulator
