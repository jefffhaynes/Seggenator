#pragma once

#include <array>
#include <cstdint>

#include "simulator/dma_model.hpp"
#include "simulator/timer_model.hpp"

namespace dseg::simulator {

/// The chip's interrupt controller. It knows which interrupts the program has turned on, and runs
/// the firmware's handlers for those that wait. The USB controller's interrupt is not here: the
/// USB stack turns it on and handles it by itself.
class InterruptController {
 public:
  /// Everything that can ask for an interrupt. All of it has to outlive this object.
  InterruptController(const DmaModel& dma1, const DmaModel& dma2, const TimerModel& timer)
      : dma1_{dma1}, dma2_{dma2}, timer_{timer} {}

  /// Turns interrupts on, 32 to a word.
  void enable(std::uint32_t word, std::uint32_t mask) { enabled_.at(word) |= mask; }
  /// Whether any interrupt is on.
  [[nodiscard]] bool any_enabled() const { return enabled_ != std::array<std::uint32_t, 4>{}; }

  /// Whether an interrupt waits to be handled.
  [[nodiscard]] bool waiting() const;
  /// Handles the ones that wait as the chip would: by calling the firmware's handlers.
  void handle() const;

 private:
  /// Whether the peripheral behind interrupt `number` asks for it, and the program has it on.
  [[nodiscard]] bool waiting(std::uint8_t number) const;

  const DmaModel& dma1_;
  const DmaModel& dma2_;
  const TimerModel& timer_;
  std::array<std::uint32_t, 4> enabled_{};
};

}  // namespace dseg::simulator
