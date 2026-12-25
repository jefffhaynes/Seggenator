#pragma once

#include <cstdint>
#include <deque>
#include <optional>
#include <span>
#include <vector>

#include "simulator/clock_model.hpp"
#include "simulator/dma_model.hpp"
#include "simulator/register_block.hpp"

namespace dseg::simulator {

/// A serial port of the chip, byte by byte, with 8 data bits. DMA has to move the bytes.
class UartModel final : public RegisterBlock {
 public:
  /// How one end of a line sends bytes, and expects them.
  struct Format {
    std::uint32_t hz;
    enum class Parity : std::uint8_t { None, Odd, Even } parity = Parity::None;
    unsigned stop_bits = 1;
  };

  /// What the peripheral is connected to inside the chip.
  struct Wiring {
    /// Where DMA finds the data register.
    std::uint32_t data_address;
    /// Whose clock feeds the peripheral.
    ClockModel::Bus bus;
    unsigned receive_channel;
    /// Nothing for a port whose output pin the board uses for something else.
    std::optional<unsigned> send_channel;
  };

  /// Whether each signal gets through between the peripheral and the target.
  struct Pins {
    bool receives;
    bool sends;
  };

  /// `clocks` and `dma` have to outlive this object.
  UartModel(const ClockModel& clocks, DmaModel& dma, const Wiring& wiring)
      : clocks_{clocks}, dma_{dma}, wiring_{wiring} {}

  std::uint32_t read(std::uint32_t offset, std::uint64_t now) override;
  void write(std::uint32_t offset, std::uint32_t value, std::uint64_t now) override;
  void reset() override;
  [[nodiscard]] bool as_after_reset() const override {
    return divider_ == 0 && control_ == 0 && control2_ == 0 && control3_ == 0;
  }

  /// Takes over what is on the target's side of `before`, which a reset of the chip leaves alone.
  void keep_target_side(const UartModel& before) {
    arriving_ = before.arriving_;
    at_target_ = before.at_target_;
  }

  /// Whether `advance` would do anything. Quick, because it is asked all the time.
  [[nodiscard]] bool due(std::uint64_t now) const {
    return (!arriving_.empty() && arriving_.front().ends_at <= now) ||
           (leaving_ && leaving_->ends_at <= now) || received_.has_value() || can_take_byte();
  }
  /// Does what has happened until `now`.
  void advance(std::uint64_t now, const Pins& pins);

  /// The target starts to send `bytes`, after the ones that it is sending.
  void target_sends(std::span<const std::uint8_t> bytes, const Format& format, std::uint64_t now);
  /// Whether it has not finished.
  [[nodiscard]] bool target_is_sending() const { return !arriving_.empty(); }
  /// Whether the peripheral has a byte on the line or in line for it.
  [[nodiscard]] bool probe_is_sending() const { return leaving_ || waiting_ || can_take_byte(); }

  /// What the target has received since the last call, with a receiver set to `format`.
  [[nodiscard]] std::vector<std::uint8_t> take_sent(const Format& format);

 private:
  /// A byte on the line.
  struct Frame {
    std::uint8_t byte;
    /// Exactly, where `format` has the nearest whole number.
    double hz;
    Format format;
    /// When its last stop bit is over.
    std::uint64_t ends_at;
  };

  /// From the start bit to the last stop bit.
  [[nodiscard]] static unsigned bits_per_byte(const Format& format);

  /// What a receiver makes of a byte, if it is set to `hz` and to this parity.
  [[nodiscard]] static std::uint8_t received_at(const Frame& frame, double hz,
                                                Format::Parity parity);

  void receive(const Frame& frame);
  /// Gives the received byte to DMA, if it takes it.
  void hand_over();
  /// Whether DMA has a byte and there is room for it.
  [[nodiscard]] bool can_take_byte() const;
  void take_byte();
  /// Starts the next byte if the line is free.
  void send_next(std::uint64_t now);

  [[nodiscard]] bool on(std::uint32_t control_bit) const;
  /// What the peripheral is set to.
  [[nodiscard]] double hz() const;
  [[nodiscard]] Format format() const;

  const ClockModel& clocks_;
  DmaModel& dma_;
  Wiring wiring_;

  std::uint32_t divider_ = 0;
  std::uint32_t control_ = 0;
  std::uint32_t control2_ = 0;
  std::uint32_t control3_ = 0;

  std::deque<Frame> arriving_;
  std::optional<std::uint8_t> received_;
  bool overrun_ = false;
  /// The program has read the status with the flag on it, which is half of clearing it.
  bool overrun_seen_ = false;

  /// The byte on the line, and the one after it.
  std::optional<Frame> leaving_;
  std::optional<std::uint8_t> waiting_;
  bool sent_ = true;
  bool sent_seen_ = false;
  std::vector<Frame> at_target_;
};

}  // namespace dseg::simulator
