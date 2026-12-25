#pragma once

#include <cstdint>

#include "simulator/clock_model.hpp"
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

/// The chip's two serial ports, and what moves their bytes: DMA.
class SerialModel {
 public:
  /// `clocks` has to outlive this object.
  explicit SerialModel(const ClockModel& clocks) : clocks_{clocks} {}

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

 private:
  const ClockModel& clocks_;
  MemoryMap memory_;
  DmaModel dma1_{memory_};
  DmaModel dma2_{memory_};
  PinRemapModel remap_;
  UartModel trace_{clocks_,
                   dma1_,
                   {.data_address = 0x4001'3804,
                    .bus = ClockModel::Bus::Apb2,
                    .receive_channel = 5,
                    .send_channel = {}}};
  UartModel port_{clocks_,
                  dma2_,
                  {.data_address = 0x4000'4C04,
                   .bus = ClockModel::Bus::Apb1,
                   .receive_channel = 3,
                   .send_channel = 5}};
};

}  // namespace dseg::simulator
