#pragma once

#include <cstdint>
#include <optional>

#include "simulator/clock_model.hpp"

namespace dseg::simulator {

/// An SPI master in mode 3, bit by bit. Whoever owns it moves time along and connects the pins.
class SpiModel {
 public:
  /// `bus` is the one whose clock feeds the peripheral. `clocks` has to outlive this object.
  SpiModel(const ClockModel& clocks, ClockModel::Bus bus) : clocks_{&clocks}, bus_{bus} {}

  /// What the peripheral does at one moment.
  enum class Event : std::uint8_t { ClockFell, ClockRose, Sampled };

  [[nodiscard]] std::uint32_t read(std::uint32_t offset, std::uint64_t now);
  void write(std::uint32_t offset, std::uint32_t value, std::uint64_t now);

  /// Back to the state after power-up. A peripheral that is broken for good stays so.
  void reset(std::uint64_t now);

  /// When the next event is due, or nothing while the bus is idle.
  [[nodiscard]] std::optional<std::uint64_t> next_event() const;
  /// Does the next event. `input` is the level of the input pin at that moment.
  Event step(bool input);

  [[nodiscard]] bool enabled() const { return (control_ & kEnable) != 0; }

  [[nodiscard]] bool clock_level() const { return clock_; }

  [[nodiscard]] bool output_level() const { return output_; }

  /// How a peripheral that stopped answering gets well again.
  enum class Cure : std::uint8_t { None, Reset };

  /// Makes the peripheral stop answering, as a fault in the hardware would, once it has sent
  /// `bytes` more.
  void break_down(Cure cure, unsigned bytes) {
    broken_ = bytes == 0;
    bytes_until_broken_ = bytes;
    cure_ = cure;
  }

 private:
  static constexpr std::uint32_t kEnable = 1U << 6;

  void start_byte(std::uint8_t byte, std::uint64_t at);
  /// The last bit is in, so the program can read the byte. The bus is busy a little longer.
  void receive_byte();
  void finish_byte();
  [[nodiscard]] bool busy(std::uint64_t now) const { return shifting_ || now < idle_at_; }
  [[nodiscard]] bool samples_late() const { return (high_speed_ & 1) != 0; }
  /// Core clock cycles in half an SPI clock.
  [[nodiscard]] std::uint64_t half_clock() const;

  const ClockModel* clocks_;
  ClockModel::Bus bus_;
  std::uint32_t control_ = 0;
  std::uint32_t high_speed_ = 0;

  bool clock_ = true;
  bool output_ = true;
  std::optional<std::uint8_t> waiting_;
  std::optional<std::uint8_t> received_;

  bool shifting_ = false;
  /// When the peripheral reports the end of the last byte.
  std::uint64_t idle_at_ = 0;
  std::uint8_t shift_out_ = 0;
  std::uint8_t shift_in_ = 0;
  unsigned bit_ = 0;
  Event next_ = Event::ClockFell;
  std::uint64_t next_at_ = 0;
  bool broken_ = false;
  unsigned bytes_until_broken_ = 0;
  Cure cure_ = Cure::None;
};

}  // namespace dseg::simulator
