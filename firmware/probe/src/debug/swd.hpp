/// Serial Wire Debug: SPI1 for whole bytes, bit-banging for the odd bits.
///
/// SPI1's clock drives SWCLK through U4. Its output drives the probe's side of the data line
/// through R4, its input reads that side, and U5 joins it to the target in the direction
/// `board::kDataOut` selects. At each turnaround the engine turns U5 round and makes the output
/// pin an input, so that R4 carries no current while the target drives.
///
/// A transaction is not a whole number of bytes: 8 bits of request, a turnaround, 3 bits of
/// acknowledge, 32 bits of data and one of parity, and another turnaround. The request and the
/// data go through SPI1, the rest is bit-banged on the same pins. Switching between the two is
/// one write to the port's configuration register while SWCLK is high, which makes no edge. SWD
/// does not care how long the clock pauses.
///
/// SPI1 divides 72 MHz by 2 to 256, for 36 MHz down to 281.25 kHz. Below that everything is
/// bit-banged.

#pragma once

#include <bit>
#include <cstddef>
#include <cstdint>
#include <span>

#include "board/board.hpp"
#include "chip/clock_tree.hpp"
#include "debug/pin_set.hpp"
#include "debug/transfer.hpp"
#include "debug/wire_clock.hpp"
#include "debug/wire_spi.hpp"

namespace dseg::debug {

/// Protocol options, which the host sets.
struct SwdOptions {
  /// Clocks in a turnaround, 1 to 4.
  std::uint8_t turnaround = 1;
  /// Clock a data phase after a WAIT or FAULT, too. The target needs this while its overrun
  /// detection (`CTRL/STAT.ORUNDETECT`) is on.
  bool always_data_phase = false;
  /// Clocks with the data line low after each transaction.
  std::uint8_t idle_cycles = 0;
};

/// A running SWD session. Creating one takes the target's debug lines, destroying it gives them
/// back.
class Swd {
 public:
  static constexpr WireClock::Source kSource{chip::ClockTree::kPclk2Hz};

  Swd(const SwdOptions& options, std::uint32_t hz);
  ~Swd() = default;
  Swd(const Swd&) = delete;
  Swd& operator=(const Swd&) = delete;

  void set_options(const SwdOptions& options) { options_ = options; }

  /// Picks the fastest clock at or below `hz`, and the sampling point that suits it. Returns the
  /// clock.
  std::uint32_t set_clock(std::uint32_t hz);

  /// Reads each bit half a clock later or not, whatever `set_clock` picked, until its next call.
  /// At 36 MHz, which one works depends on the target and the cable, and the host finds out by
  /// trying. Slower clocks only have the normal sampling point: false if asked for the late one.
  [[nodiscard]] bool set_late_sampling(bool late);

  /// One transaction. Access-port reads are posted: the value belongs to the previous one.
  [[nodiscard]] Answer access(Request request, std::uint32_t data);

  /// The lines that `set_pins` can set.
  static constexpr PinSet kPins{PinSet::kClock | PinSet::kData | PinSet::kJtagReset};
  /// Puts the lines in `chosen` at the levels in `levels`, until the next clocks move them.
  void set_pins(PinSet levels, PinSet chosen);

  /// Sends the first `count` bits of `bits`, lowest first: line resets and switching sequences.
  void send(std::span<const std::uint8_t> bits, std::size_t count);

  /// Who drives SWDIO once the bits asked for have arrived.
  enum class NextDriver : std::uint8_t {
    Probe,
    Target,  ///< More bits are to be received right away.
  };

  /// Stores the next `count` bits from the target in `bits`, lowest first.
  void receive(std::span<std::uint8_t> bits, std::size_t count, NextDriver next);

  /// How many bytes hold `bits` bits, as `send` and `receive` take them.
  [[nodiscard]] static constexpr std::size_t bytes_for(std::size_t bits) { return (bits + 7) / 8; }

  /// The first byte of a transaction: start, APnDP, RnW, A2, A3, parity, stop, park.
  [[nodiscard]] static constexpr std::uint8_t header(Request request) {
    const std::uint8_t bits = request.wire_bits();
    return static_cast<std::uint8_t>(0x81U | (std::uint32_t{bits} << 1) |
                                     (std::uint32_t{parity(bits)} << 5));
  }

  /// Even parity.
  [[nodiscard]] static constexpr bool parity(std::uint32_t value) {
    return std::popcount(value) % 2 == 1;
  }

 private:
  /// Whether SPI1 can take over: the clock is one it can make, and SWCLK rests high, where SPI1
  /// starts from. `set_pins` may have left it low, and handing it over then would make an edge.
  [[nodiscard]] bool spi_ready() const;
  /// Gets SPI1 and the pins back to idle if SPI1 has failed since the last call.
  void recover();

  // The phases of a transaction, each starting and ending with SWCLK high.
  [[nodiscard]] Answer transact(Request request, std::uint32_t data);
  [[nodiscard]] Answer read_data();
  [[nodiscard]] Answer write_data(std::uint32_t data);
  void skip_data(Request request);
  void idle();

  void turn_to_target();
  void turn_to_probe(bool level);

  // Whole bytes, through SPI1 where it can.
  void send_bytes(std::uint32_t word, unsigned count);
  [[nodiscard]] std::uint32_t receive_word();

  // Single bits.
  void send_bit(bool bit);
  [[nodiscard]] bool receive_bit();
  void send_bits(std::uint32_t value, unsigned count);
  /// Clocks up to 32 bits in.
  [[nodiscard]] std::uint32_t receive_bits(unsigned count);
  /// Lets `count` clocks go by, without the wait that reading takes.
  void skip_bits(unsigned count);

  board::TargetDrive drive_;
  SwdOptions options_;
  WireSpi spi_;
};

}  // namespace dseg::debug
