#pragma once

#include <algorithm>
#include <cstdint>

#include "chip/clock_tree.hpp"
#include "chip/peripheral.hpp"
#include "chip/register.hpp"

namespace dseg::chip {

/// An asynchronous serial port: 8 data bits, lowest bit first. DMA moves the bytes.
class Uart {
 public:
  enum class Parity : std::uint8_t { None, Odd, Even };
  enum class StopBits : std::uint8_t { One, Two };

  /// What follows the 8 data bits of each byte. A byte that arrives with the wrong parity is taken
  /// all the same.
  struct Frame {
    Parity parity = Parity::None;
    StopBits stop_bits = StopBits::One;
    bool operator==(const Frame&) const = default;
  };

  /// A bit rate that the peripheral can make.
  class Rate {
   public:
    [[nodiscard]] constexpr std::uint32_t hz() const { return clock_hz_ / divider_; }

   private:
    friend class Uart;
    constexpr Rate(std::uint32_t clock_hz, std::uint32_t divider)
        : clock_hz_{clock_hz}, divider_{divider} {}

    std::uint32_t clock_hz_;
    std::uint32_t divider_;
  };

  enum class Direction : std::uint8_t { Receive, Both };

  constexpr Uart(std::uint32_t base, Peripheral peripheral, std::uint32_t clock_hz)
      : clock_hz_{clock_hz},
        peripheral_{peripheral},
        status_{base},
        data_address_{base + 0x04},
        rate_{base + 0x08},
        control_{base + 0x0C},
        control2_{base + 0x10},
        control3_{base + 0x14} {}

  /// The rate has to be the clock divided by a number of 16 bits, 16 or more.
  [[nodiscard]] constexpr std::uint32_t max_hz() const { return clock_hz_ / kMinDivider; }
  [[nodiscard]] constexpr std::uint32_t min_hz() const {
    return (clock_hz_ + kMaxDivider - 1) / kMaxDivider;
  }
  /// The rate closest to `hz`, which is brought into range first.
  [[nodiscard]] constexpr Rate closest_rate(std::uint32_t hz) const {
    const std::uint32_t within = std::clamp(hz, min_hz(), max_hz());
    return Rate{clock_hz_, (clock_hz_ + (within / 2)) / within};
  }

  /// Turns the port on, with no parity and one stop bit. From now on it asks its DMA channels to
  /// take and bring bytes.
  void start(Rate rate, Direction direction) const;
  /// Change a running port. A byte on its way is garbled.
  void set_rate(Rate rate) const { rate_.write(rate.divider_); }
  void set_frame(const Frame& frame, Direction direction) const;
  void stop() const;

  /// Announces bytes to send. Without this, `idle` could still be true from the last ones when DMA
  /// has not brought the first of the new ones yet.
  void expect_bytes() const;
  /// Whether the last byte has left completely, stop bit included.
  [[nodiscard]] bool idle() const { return status_.read().sent == 1; }
  /// Whether a byte arrived before DMA had taken the one before it. Reads as true until the next
  /// byte arrives.
  [[nodiscard]] bool overrun() const { return status_.read().overrun == 1; }

  /// Where DMA finds the bytes received and leaves those to send.
  [[nodiscard]] constexpr std::uint32_t data_address() const { return data_address_; }

 private:
  static constexpr std::uint32_t kMinDivider = 16;
  static constexpr std::uint32_t kMaxDivider = 0xFFFF;

  struct Status {
    std::uint32_t parity_error : 1;
    std::uint32_t framing_error : 1;
    std::uint32_t noise : 1;
    std::uint32_t overrun : 1;
    std::uint32_t line_idle : 1;
    std::uint32_t received : 1;
    std::uint32_t sent : 1;
    std::uint32_t transmit_empty : 1;
    std::uint32_t line_break : 1;
    std::uint32_t clear_to_send_changed : 1;
    std::uint32_t reserved_10 : 22;
  };
  struct Control {
    std::uint32_t send_break : 1;
    std::uint32_t mute : 1;
    std::uint32_t receive : 1;
    std::uint32_t send : 1;
    std::uint32_t interrupts : 5;
    std::uint32_t odd_parity : 1;
    std::uint32_t parity : 1;
    std::uint32_t wake_by_address : 1;
    std::uint32_t nine_bits : 1;
    std::uint32_t enable : 1;
    std::uint32_t reserved_14 : 18;
  };
  struct Control2 {
    std::uint32_t other_modes : 12;
    /// 0 for one stop bit, 2 for two.
    std::uint32_t stop_bits : 2;
    std::uint32_t local_network : 1;
    std::uint32_t reserved_15 : 17;
  };
  struct Control3 {
    std::uint32_t error_interrupt : 1;
    std::uint32_t other_modes : 5;
    std::uint32_t receive_by_dma : 1;
    std::uint32_t send_by_dma : 1;
    std::uint32_t request_to_send : 1;
    std::uint32_t clear_to_send : 1;
    std::uint32_t reserved_10 : 22;
  };

  std::uint32_t clock_hz_;
  Peripheral peripheral_;
  Register<Status> status_;
  std::uint32_t data_address_;
  RawRegister rate_;
  Register<Control> control_;
  Register<Control2> control2_;
  Register<Control3> control3_;
};

/// On APB2, so up to 4.5 Mbit/s. Receives trace data.
inline constexpr Uart kUsart1Port{0x4001'3800, kUsart1, ClockTree::kPclk2Hz};
/// On APB1, so up to 2.25 Mbit/s. The serial port to the target.
inline constexpr Uart kUart4Port{0x4000'4C00, kUart4, ClockTree::kPclk1Hz};

}  // namespace dseg::chip
