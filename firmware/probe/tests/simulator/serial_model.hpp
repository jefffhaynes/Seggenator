#pragma once

#include <array>
#include <cstdint>

#include "simulator/dma_model.hpp"
#include "simulator/memory_map.hpp"
#include "simulator/register_block.hpp"
#include "simulator/uart_model.hpp"

namespace dseg::simulator {

/// Which pins some peripherals use: the one register of that kind that the firmware needs.
class PinRemapModel final : public RegisterBlock {
 public:
  std::uint32_t read(std::uint32_t offset, std::uint64_t now) override;
  void write(std::uint32_t offset, std::uint32_t value, std::uint64_t now) override;
  void reset() override { remap2_ = 0; }
  [[nodiscard]] bool as_after_reset() const override { return remap2_ == 0; }

  /// Whether USART1 listens to PA8.
  [[nodiscard]] bool usart1_on_pa8() const;

 private:
  std::uint32_t remap2_ = 0;
};

/// The chip's two serial ports, and what moves their bytes: DMA, and its interrupts.
class SerialModel {
 public:
  [[nodiscard]] MemoryMap& memory() { return memory_; }
  [[nodiscard]] DmaModel& dma1() { return dma1_; }
  [[nodiscard]] DmaModel& dma2() { return dma2_; }
  [[nodiscard]] PinRemapModel& remap() { return remap_; }
  /// USART1, which receives the target's trace output.
  [[nodiscard]] UartModel& trace() { return trace_; }
  /// UART4, the target's serial port.
  [[nodiscard]] UartModel& port() { return port_; }

  /// Takes over what is on the target's side of `before`, which a reset of the chip leaves alone.
  void keep_target_side(const SerialModel& before) {
    trace_.keep_target_side(before.trace_);
    port_.keep_target_side(before.port_);
  }

  /// Turns interrupts on, 32 to a word.
  void enable_interrupts(std::uint32_t word, std::uint32_t mask) { enabled_.at(word) |= mask; }
  /// Whether any interrupt is on.
  [[nodiscard]] bool interrupts_enabled() const {
    return enabled_ != std::array<std::uint32_t, 4>{};
  }

  /// Whether an interrupt waits to be handled.
  [[nodiscard]] bool interrupt_pending() const;
  /// Handles the ones that wait as the chip would: by calling the firmware's handlers.
  void handle_interrupts() const;

 private:
  /// Whether the peripheral behind interrupt `number` asks for it, and the program has it on.
  [[nodiscard]] bool pending(std::uint8_t number) const;

  MemoryMap memory_;
  DmaModel dma1_{memory_};
  DmaModel dma2_{memory_};
  PinRemapModel remap_;
  UartModel trace_{
      dma1_,
      {.data_address = 0x4001'3804, .bus_cycles = 2, .receive_channel = 5, .send_channel = {}}};
  UartModel port_{
      dma2_,
      {.data_address = 0x4000'4C04, .bus_cycles = 1, .receive_channel = 3, .send_channel = 5}};
  std::array<std::uint32_t, 4> enabled_{};
};

}  // namespace dseg::simulator
