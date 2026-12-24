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
#include <expected>
#include <optional>
#include <span>

#include "board/board.hpp"
#include "chip/clock_tree.hpp"
#include "chip/spi.hpp"
#include "debug/transfer.hpp"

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
  static constexpr std::uint32_t kMaxHz = chip::ClockTree::kPclk2Hz / 2;
  static constexpr std::uint32_t kMinHz = 1'000;
  /// The slowest clock SPI1 can make.
  static constexpr std::uint32_t kMinSpiHz = chip::ClockTree::kPclk2Hz / 256;

  Swd(const SwdOptions& options, std::uint32_t hz);
  ~Swd();
  Swd(const Swd&) = delete;
  Swd& operator=(const Swd&) = delete;

  void set_options(const SwdOptions& options) { options_ = options; }

  /// Picks the fastest clock at or below `hz`, and the sampling point that suits it. Returns the
  /// clock.
  std::uint32_t set_clock(std::uint32_t hz);

  /// Overrides the sampling point until the next `set_clock`. At 36 MHz, which one works depends
  /// on the target and the cable, and the host finds out by trying.
  void set_sampling(chip::Spi::Sampling sampling);

  /// One transaction. Access-port reads are posted: the value belongs to the previous one.
  [[nodiscard]] Answer access(Request request, std::uint32_t data) const;

  /// Sends the first `count` bits of `bits`, lowest first: line resets and switching sequences.
  void send(std::span<const std::uint8_t> bits, std::size_t count) const;

  /// Stores the next `count` bits from the target in `bits`, lowest first.
  void receive(std::span<std::uint8_t> bits, std::size_t count) const;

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
  template <typename Value>
  using SpiResult = std::expected<Value, chip::SpiError>;

  void start_spi() const;
  /// Gets SPI1 and the pins back to idle after SPI1 has failed in mid-transaction.
  void recover() const;

  // The phases of a transaction, each starting and ending with SWCLK high.
  [[nodiscard]] SpiResult<Answer> transact(Request request, std::uint32_t data) const;
  [[nodiscard]] SpiResult<Answer> read_data() const;
  [[nodiscard]] SpiResult<Answer> write_data(std::uint32_t data) const;
  void skip_data(Request request) const;
  void idle() const;

  static void turn_to_target();
  static void turn_to_probe(bool level);

  // Whole bytes, through SPI1 where the clock allows.
  [[nodiscard]] SpiResult<void> send_bytes(std::uint32_t word, unsigned count) const;
  [[nodiscard]] SpiResult<std::uint32_t> receive_word() const;

  // Single bits.
  void send_bit(bool bit) const;
  [[nodiscard]] bool receive_bit() const;
  void send_bits(std::uint32_t value, unsigned count) const;
  /// Clocks up to 64 bits in and returns the first 32.
  [[nodiscard]] std::uint32_t receive_bits(unsigned count) const;
  /// Lets `count` clocks go by.
  void skip_bits(unsigned count) const { static_cast<void>(receive_bits(count)); }

  board::TargetDrive drive_;
  SwdOptions options_;
  /// SPI1's divider, or nothing when the clock is too slow for it.
  std::optional<chip::Spi::Divider> divider_;
  chip::Spi::Sampling sampling_ = chip::Spi::Sampling::Normal;
  /// Busy-wait passes in half a clock of a bit-banged phase.
  std::uint32_t half_clock_ = 0;
};

}  // namespace dseg::debug
