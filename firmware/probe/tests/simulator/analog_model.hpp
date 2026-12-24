#pragma once

#include <cstdint>
#include <optional>

#include "simulator/clock_model.hpp"
#include "simulator/register_block.hpp"

namespace dseg::simulator {

/// The target's supply and reset lines as voltages, and the chip's ADC, which measures them.
class AnalogModel final : public RegisterBlock {
 public:
  /// `clocks` has to outlive this object.
  explicit AnalogModel(const ClockModel& clocks) : clocks_{clocks} {}

  std::uint32_t read(std::uint32_t offset, std::uint64_t now) override;
  void write(std::uint32_t offset, std::uint32_t value, std::uint64_t now) override;
  void reset() override;
  [[nodiscard]] bool as_after_reset() const override {
    return control2_ == 0 && sample_times1_ == 0 && sample_times2_ == 0 && sequence_ == 0;
  }

  /// Takes over the voltages in `before`, which a reset of the chip at `now` leaves alone. The
  /// chip lets go of the lines, and a broken converter stays broken.
  void keep_target_side(const AnalogModel& before, std::uint64_t now);

  /// What the probe does: puts its 3.3 V on the target's supply, and pulls the target's reset.
  void set_outputs(bool powers, bool resets, std::uint64_t now);

  // What is on the cable.

  /// The target has had this supply for longer than the filters take.
  void start_with_target_supply(double millivolts);
  /// The target has a supply of its own from now on, with this voltage. None if 0.
  void set_target_supply(double millivolts, std::uint64_t now);
  /// The target's supply line is shorted to ground, or no longer is.
  void set_shorted(bool shorted, std::uint64_t now);
  /// The voltage on the target's supply line.
  [[nodiscard]] double supply_millivolts(std::uint64_t now);

  /// The voltage of the chip's internal reference.
  void set_reference(double millivolts) { reference_ = millivolts; }

  /// The converter stops answering.
  void break_down() { broken_ = true; }

 private:
  /// Brings the voltages from `settled_at_` to `now`, with nothing changing in between.
  void settle(std::uint64_t now);
  void settle_step(std::uint64_t now);
  /// What the converter makes of a channel, its own error included.
  [[nodiscard]] std::uint32_t convert(std::uint32_t channel) const;
  void start(std::uint64_t now);
  void calibrate(std::uint64_t now);
  /// Throws if the converter's clock is faster than it may be. Returns the length of a cycle.
  [[nodiscard]] std::uint64_t cycle() const;
  [[nodiscard]] std::uint32_t sample_time(std::uint32_t channel) const;

  const ClockModel& clocks_;

  std::uint32_t control2_ = 0;
  std::uint32_t sample_times1_ = 0;
  std::uint32_t sample_times2_ = 0;
  std::uint32_t sequence_ = 0;
  std::uint32_t data_ = 0;
  bool converted_ = false;
  std::optional<std::uint64_t> on_since_;
  /// When the conversion or the calibration under way will be done.
  std::optional<std::uint64_t> converting_until_;
  std::optional<std::uint64_t> calibrating_until_;
  unsigned calibrations_ = 0;
  bool broken_ = false;
  double reference_ = 1'200;

  bool powers_ = false;
  bool resets_ = false;
  bool shorted_ = false;
  double target_supply_ = 0;
  double supply_ = 0;
  // The two lines behind their filters.
  double filtered_supply_ = 0;
  double filtered_reset_ = 0;
  std::uint64_t settled_at_ = 0;
};

}  // namespace dseg::simulator
