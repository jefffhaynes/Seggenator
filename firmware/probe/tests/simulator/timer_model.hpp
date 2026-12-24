#pragma once

#include <cstdint>
#include <optional>

#include "simulator/clock_model.hpp"
#include "simulator/register_block.hpp"

namespace dseg::simulator {

/// A basic timer of the chip: it counts up to its limit, starts over, and asks for an interrupt
/// each time.
class TimerModel final : public RegisterBlock {
 public:
  /// `bus` is the one that the timer is on. `clocks` has to outlive this object.
  TimerModel(const ClockModel& clocks, ClockModel::Bus bus) : clocks_{clocks}, bus_{bus} {}

  std::uint32_t read(std::uint32_t offset, std::uint64_t now) override;
  void write(std::uint32_t offset, std::uint32_t value, std::uint64_t now) override;
  void reset() override;
  [[nodiscard]] bool as_after_reset() const override {
    return !running() && !interrupt_enabled_ && !updated_ && prescaler_ == 0 && limit_ == kNoLimit;
  }

  /// Whether `advance` would do anything. Quick, because it is asked all the time.
  [[nodiscard]] bool due(std::uint64_t now) const { return next_update_ && *next_update_ <= now; }
  /// Does what has happened until `now`.
  void advance(std::uint64_t now);

  /// Whether the timer asks for its interrupt.
  [[nodiscard]] bool interrupts() const { return updated_ && interrupt_enabled_; }

 private:
  static constexpr std::uint32_t kNoLimit = 0xFFFF;

  [[nodiscard]] bool running() const { return next_update_.has_value(); }
  /// From one update to the next, in core clock cycles.
  [[nodiscard]] std::uint64_t period() const;

  const ClockModel& clocks_;
  ClockModel::Bus bus_;
  std::uint32_t prescaler_ = 0;
  /// What the counter runs with: a new prescaler counts only from the next update on.
  std::uint32_t active_prescaler_ = 0;
  std::uint32_t limit_ = kNoLimit;
  bool interrupt_enabled_ = false;
  bool updated_ = false;
  std::optional<std::uint64_t> next_update_;
};

}  // namespace dseg::simulator
