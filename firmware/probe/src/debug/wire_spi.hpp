#pragma once

#include <cstdint>

#include "chip/spi.hpp"
#include "debug/wire_clock.hpp"

namespace dseg::debug {

/// The SPI peripheral that sends and receives a debug wire's whole bytes, and the wire's clock.
///
/// An SPI that stops answering spoils the access it was used for. An access has many small steps,
/// so instead of returning that from each of them, this remembers the failure until `recover`, and
/// leaves the SPI alone until then. Steps that would do harm after a failure ask for it.
class WireSpi {
 public:
  /// Starts with the clock that `set_clock` would pick.
  WireSpi(const chip::Spi& spi, const WireClock::Source& source, std::uint32_t hz);
  ~WireSpi() { spi_.stop(); }
  WireSpi(const WireSpi&) = delete;
  WireSpi& operator=(const WireSpi&) = delete;

  [[nodiscard]] const WireClock& clock() const { return clock_; }

  /// Picks the fastest clock at or below `hz`, and the sampling point that suits it.
  void set_clock(std::uint32_t hz);
  /// Reads each bit half a clock later or not, whatever `set_clock` picked, until its next call.
  /// False if asked to do so at a clock that does not have it.
  [[nodiscard]] bool set_late_sampling(bool late);

  /// Whether the clock is one that the SPI can make. If not, it is off.
  [[nodiscard]] bool usable() const { return clock_.divider().has_value(); }

  /// See `Spi::exchange`. All ones if the SPI has failed, now or since the last `recover`.
  [[nodiscard]] std::uint32_t exchange(std::uint32_t out, unsigned count);

  /// Whether the SPI has failed since the last `recover`.
  [[nodiscard]] bool failed() const { return failed_; }
  /// Gets the SPI back to idle if it has failed since the last call. Returns whether it had.
  [[nodiscard]] bool recover();

 private:
  void start();

  chip::Spi spi_;
  WireClock::Source source_;
  WireClock clock_;
  bool late_sampling_;
  bool failed_ = false;
};

}  // namespace dseg::debug
