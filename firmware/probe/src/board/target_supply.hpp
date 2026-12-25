#pragma once

#include <chrono>
#include <cstdint>
#include <optional>

#include "chip/adc.hpp"
#include "chip/interval_timer.hpp"

namespace dseg::board {

/// The target's supply pin: what is on it, and the probe's own 3.3 V for a target without a supply.
///
/// The probe's 3.3 V must not meet another supply, so it only goes on while the pin is dead. While
/// it is on, a timer's interrupt measures the voltage every 10 ms and switches the power off if the
/// voltage has left its range: down for a short circuit, up for a target that has a supply of its
/// own after all. That works whatever the rest of the firmware is busy with.
class TargetSupply {
 public:
  /// Calibrates the converter. The clocks and `CycleClock` have to run.
  TargetSupply() : adc_{chip::Adc::start()} {}
  ~TargetSupply() { switch_off(); }
  TargetSupply(const TargetSupply&) = delete;
  TargetSupply& operator=(const TargetSupply&) = delete;

  /// Powers the target from the probe, which takes about 30 ms. False, with the power off, if the
  /// pin already has a voltage on it, or if it does not get into its range and stay there, as with
  /// a short circuit.
  [[nodiscard]] bool switch_on();
  void switch_off();
  [[nodiscard]] bool is_on() const;

  /// The voltage on the pin, wherever it comes from, behind a filter with a time constant of 5 ms.
  /// Nothing if the converter does not work.
  [[nodiscard]] std::optional<std::uint16_t> millivolts() const;

  /// The voltage of the target's nRESET, behind a filter like that one.
  [[nodiscard]] std::optional<std::uint16_t> reset_millivolts() const;

  /// Whether nRESET is above half the supply. It is low without a supply.
  [[nodiscard]] bool reset_is_high() const;

 private:
  /// What the timer does while the power is on.
  void check();
  /// Measures a channel behind a divider by two.
  [[nodiscard]] std::optional<std::uint16_t> read(chip::Adc::Channel channel) const;

  std::optional<chip::Adc> adc_;
  /// Lives while the power is on.
  std::optional<chip::IntervalTimer> guard_;
};

}  // namespace dseg::board
