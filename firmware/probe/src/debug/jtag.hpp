/// JTAG: SPI2 for whole bytes, bit-banging for the odd bits.
///
/// SPI2 makes TCK and TDI and reads TDO. TCK reaches the same translator as SWCLK, through R5,
/// so SPI1's clock pin has to be an input meanwhile. TMS is SWDIO's line, which its GPIO drives.
///
/// JTAG changes TMS and TDI, and the target TDO, on the falling edge of TCK, and samples them on
/// the rising edge, which is SPI mode 3. The SPI can't make TMS, but TMS only changes where the
/// TAPs change state and at the end of a scan. In between, whole bytes go through the SPI.
///
/// SPI2 divides 36 MHz by 2 to 256, for 18 MHz down to 140.625 kHz. Below that everything is
/// bit-banged.
///
/// TDO starts out on a falling edge, so its way through the translators and the target has only
/// half a clock until the rising edge. That is 55 ns at 9 MHz, of which SPI2 needs 10 ns, and the
/// way takes about 15 to 35 ns. At 18 MHz it is too short, so SPI2 samples late there: just ahead
/// of the next falling edge, before which the target can't change TDO again. A whole clock at
/// 36 MHz would be too short for most targets once more.

#pragma once

#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>

#include "board/board.hpp"
#include "chip/clock_tree.hpp"
#include "debug/jtag_chain.hpp"
#include "debug/pin_set.hpp"
#include "debug/transfer.hpp"
#include "debug/wire_clock.hpp"

namespace dseg::debug {

/// A running JTAG session. Creating one takes the target's debug lines, destroying it gives them
/// back. It assumes that the TAPs are in Run-Test/Idle at each access, as CMSIS-DAP does.
class Jtag {
 public:
  static constexpr WireClock::Source kSource{chip::ClockTree::kPclk1Hz};

  Jtag(const JtagChain& chain, std::uint8_t idle_cycles, std::uint32_t hz);
  ~Jtag();
  Jtag(const Jtag&) = delete;
  Jtag& operator=(const Jtag&) = delete;

  /// Picks the fastest clock at or below `hz`, and returns it.
  std::uint32_t set_clock(std::uint32_t hz);

  /// Clocks spent in Run-Test/Idle after each access.
  void set_idle_cycles(std::uint8_t cycles) { idle_cycles_ = cycles; }

  void set_chain(const JtagChain& chain);
  /// Picks the device that accesses go to. False if the chain has no such device.
  ///
  /// The next access then loads its instruction, even if it is the last one loaded: a TAP that is
  /// reset loses its instruction, and a target can do that by itself at any time. Calling this at
  /// the start of each batch of accesses limits what such a reset can spoil to one batch.
  [[nodiscard]] bool select(std::size_t device);

  /// One access to an Arm debug port (JTAG-DP). Every read is posted: the value belongs to the
  /// read before it.
  ///
  /// A JTAG-DP has one acknowledge for "done" and "failed", so a fault comes back as `Ok` and
  /// shows only in CTRL/STAT. CMSIS-DAP leaves looking there to the host.
  [[nodiscard]] Answer access(Request request, std::uint32_t data);

  /// Resets the TAPs and reads the selected device's IDCODE. A device without one answers 0 in
  /// the lowest bit. Nothing if the SPI failed.
  [[nodiscard]] std::optional<std::uint32_t> read_idcode();

  /// The lines that `set_pins` can set: all of them but nRESET and the target's TDO.
  static constexpr PinSet kPins{PinSet::kClock | PinSet::kData | PinSet::kJtagDataOut |
                                PinSet::kJtagReset};
  /// Puts the lines in `chosen` at the levels in `levels`, until the next clocks move them. A
  /// session has to be running.
  static void set_pins(PinSet levels, PinSet chosen);

  /// Clocks the first `count` bits of `levels` out on TMS, lowest first, with TDI high.
  void send(std::span<const std::uint8_t> levels, std::size_t count);

  /// Clocks `count` cycles with TMS at one level. `tdi` holds the bits to send, lowest first,
  /// and `tdo` takes the bits received. It may be empty if nobody wants them. False if the SPI
  /// failed on the way.
  [[nodiscard]] bool exchange(bool tms, std::span<const std::uint8_t> tdi,
                              std::span<std::uint8_t> tdo, std::size_t count);

 private:
  /// Clocks up to 32 cycles with TMS at one level, and returns TDO's.
  std::uint32_t clock_word(bool tms, std::uint32_t tdi, unsigned count);
  /// Whether the SPI can take over: the clock is one it can make, and TCK rests high, where the
  /// SPI starts from. `set_pins` may have left it low, and handing it over then would make an edge.
  [[nodiscard]] bool spi_ready() const;
  /// As much of `clock_word` as the SPI can do: `bytes` whole bytes, at least one.
  [[nodiscard]] std::uint32_t clock_bytes(std::uint32_t tdi, unsigned bytes);
  [[nodiscard]] bool clock_bit(bool tms, bool tdi) const;

  /// Clocks up to 32 levels of TMS with TDI high: moves between TAP states.
  void move(std::uint32_t tms, unsigned count) const;
  /// Shifts up to 64 bits, lowest first, in Shift-IR or Shift-DR. With `last`, TMS goes high on
  /// the final bit, which leaves that state.
  std::uint64_t shift(std::uint64_t bits, unsigned count, bool last);
  /// Shifts ones: the BYPASS instruction, and filler for the devices in BYPASS.
  void shift_ones(unsigned count, bool last);

  void load_instruction(std::uint8_t instruction);
  void forget_instruction() { instruction_.reset(); }
  /// The instruction that gives access to the register `request` is about.
  [[nodiscard]] static std::uint8_t instruction_for(Request request);

  void start_spi() const;
  /// Gets SPI2 back to idle if it has failed since the last call. Returns whether it had. The
  /// TAPs are then in the middle of some scan, and the host has to reset them.
  [[nodiscard]] bool recover();

  board::TargetDrive drive_;
  JtagChain chain_;
  std::uint8_t idle_cycles_;
  WireClock clock_;
  /// The instruction in the selected device, if it is known.
  std::optional<std::uint8_t> instruction_;
  /// The SPI has stopped answering. The rest of the scan is skipped.
  bool spi_failed_ = false;
};

}  // namespace dseg::debug
