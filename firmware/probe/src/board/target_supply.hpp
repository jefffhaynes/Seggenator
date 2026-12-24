#pragma once

#include <chrono>
#include <cstdint>
#include <optional>

#include "chip/adc.hpp"
#include "chip/time.hpp"

namespace dseg::board {

/// The target's supply pin: what is on it, and the probe's own 3.3 V for a target without a supply.
///
/// The probe's 3.3 V must not meet another supply, so it only goes on while the pin is dead, and
/// off as soon as the voltage is not what it should be.
class TargetSupply {
 public:
  /// Calibrates the converter. The clocks and `CycleClock` have to run.
  TargetSupply() : adc_{chip::Adc::start()}, next_check_{kCheckInterval} {}
  ~TargetSupply() { switch_off(); }
  TargetSupply(const TargetSupply&) = delete;
  TargetSupply& operator=(const TargetSupply&) = delete;

  /// Powers the target from the probe, which takes 20 ms. False, with the power off, if the pin
  /// already has a voltage on it, or if it does not come up, as with a short circuit.
  [[nodiscard]] bool switch_on() const;
  static void switch_off();
  [[nodiscard]] static bool is_on();

  /// Switches the power off if the voltage has left its range: down for a short circuit, up for a
  /// target that has a supply of its own after all. Call it often; it measures every 10 ms, and
  /// only while the power is on.
  void watch();

  /// The voltage on the pin, wherever it comes from. Nothing if the converter does not work.
  [[nodiscard]] std::optional<std::uint16_t> millivolts() const;

  /// The voltage of the target's nRESET, behind a filter with a time constant of 5 ms.
  [[nodiscard]] std::optional<std::uint16_t> reset_millivolts() const;

  /// Whether nRESET is above half the supply. It is low without a supply.
  [[nodiscard]] bool reset_is_high() const;

 private:
  static constexpr std::chrono::milliseconds kCheckInterval{10};

  /// Measures a channel behind a divider by two.
  [[nodiscard]] std::optional<std::uint16_t> read(chip::Adc::Channel channel) const;

  std::optional<chip::Adc> adc_;
  chip::Deadline next_check_;
};

}  // namespace dseg::board
