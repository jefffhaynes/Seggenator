#pragma once

#include <cstdint>
#include <optional>

namespace dseg::simulator {

/// An SPI master in mode 3, bit by bit. Whoever owns it moves time along and connects the pins.
class SpiModel {
 public:
  /// `bus_cycles` is the length of a cycle of the bus clock that feeds the peripheral, in core
  /// clock cycles.
  explicit SpiModel(std::uint64_t bus_cycles) : bus_cycles_{bus_cycles} {}

  /// What the peripheral does at one moment.
  enum class Event : std::uint8_t { ClockFell, ClockRose, Sampled };

  [[nodiscard]] std::uint32_t read(std::uint32_t offset);
  void write(std::uint32_t offset, std::uint32_t value, std::uint64_t now);

  /// Back to the state after power-up. A peripheral that is broken for good stays so.
  void reset();

  /// When the next event is due, or nothing while the bus is idle.
  [[nodiscard]] std::optional<std::uint64_t> next_event() const;
  /// Does the next event. `input` is the level of the input pin at that moment.
  Event step(bool input);

  [[nodiscard]] bool enabled() const { return (control_ & kEnable) != 0; }

  [[nodiscard]] bool clock_level() const { return clock_; }

  [[nodiscard]] bool output_level() const { return output_; }

  /// How a peripheral that stopped answering gets well again.
  enum class Cure : std::uint8_t { None, Reset };

  /// Makes the peripheral stop answering, as a fault in the hardware would.
  void break_down(Cure cure) {
    broken_ = true;
    cure_ = cure;
  }

 private:
  static constexpr std::uint32_t kEnable = 1U << 6;

  void start_byte(std::uint8_t byte, std::uint64_t at);
  void finish_byte();
  [[nodiscard]] bool samples_late() const { return (high_speed_ & 1) != 0; }
  /// Core clock cycles in half an SPI clock.
  [[nodiscard]] std::uint64_t half_clock() const;

  std::uint64_t bus_cycles_;
  std::uint32_t control_ = 0;
  std::uint32_t high_speed_ = 0;

  bool clock_ = true;
  bool output_ = true;
  std::optional<std::uint8_t> waiting_;
  std::optional<std::uint8_t> received_;

  bool shifting_ = false;
  std::uint8_t shift_out_ = 0;
  std::uint8_t shift_in_ = 0;
  unsigned bit_ = 0;
  Event next_ = Event::ClockFell;
  std::uint64_t next_at_ = 0;
  bool broken_ = false;
  Cure cure_ = Cure::None;
};

}  // namespace dseg::simulator
