#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>

namespace dseg::simulator {

/// The clock controller, with the oscillators and the PLLs that it switches. How fast everything
/// runs follows from its registers alone, as on the chip, and not from what the firmware takes its
/// clocks to be.
///
/// Times are in cycles of the core's clock, at whatever frequency that runs.
class ClockModel {
 public:
  enum class Bus : std::uint8_t { Ahb, Apb1, Apb2 };

  [[nodiscard]] std::uint32_t read(std::uint32_t offset, std::uint64_t now);
  void write(std::uint32_t offset, std::uint32_t value, std::uint64_t now);

  /// What a reset leaves: the internal oscillator runs the core at 8 MHz.
  [[nodiscard]] bool as_after_reset() const { return registers_ == kAfterReset; }

  [[nodiscard]] std::uint32_t core_hz() const { return core_hz_; }
  /// How many core clock cycles a time takes.
  [[nodiscard]] double cycles(double seconds) const { return seconds * core_hz_; }
  /// How many core clock cycles one cycle of a bus's clock takes, of its timers' or of the ADC's.
  [[nodiscard]] std::uint32_t bus_cycles(Bus bus) const;
  [[nodiscard]] std::uint32_t timer_cycles(Bus bus) const;
  [[nodiscard]] std::uint32_t adc_cycles() const;

  [[nodiscard]] bool internal_oscillator_on() const;
  /// Whether a peripheral, named by its bit, gets its bus's clock.
  [[nodiscard]] bool feeds(Bus bus, unsigned bit) const;
  /// Throws unless the high-speed USB controller has all of its clocks, at the right frequencies.
  void require_usb() const;

  /// The crystal does not start.
  void break_crystal() { crystal_works_ = false; }
  [[nodiscard]] bool crystal_works() const { return crystal_works_; }
  /// The PLL does not lock.
  void break_pll() { pll_works_ = false; }

 private:
  static constexpr std::size_t kRegisters = 12;
  /// The internal oscillator runs, and flash and RAM have their clocks.
  static constexpr std::array<std::uint32_t, kRegisters> kAfterReset{0x83, 0, 0, 0, 0, 0x14};
  static constexpr std::uint32_t kInternalHz = 8'000'000;

  /// The bits of a register, counted from the lowest.
  [[nodiscard]] std::uint32_t field(std::uint32_t offset, unsigned lowest, unsigned count) const;
  /// Throws if the program changes what may only change while the PLL is off.
  void check_change(std::uint32_t offset, std::uint32_t before) const;
  /// Follows the oscillators' switches.
  void switch_oscillators(std::uint64_t now);
  /// Lets the core change to the clock asked for, once that is ready.
  void switch_core(std::uint64_t now);
  [[nodiscard]] std::uint32_t pll_input_hz() const;
  [[nodiscard]] std::uint32_t pll_hz() const;

  std::array<std::uint32_t, kRegisters> registers_ = kAfterReset;
  std::uint32_t core_hz_ = kInternalHz;
  /// The clock that the core runs on, as in the configuration register.
  std::uint32_t source_ = 0;
  /// When each is ready, while it is on.
  std::optional<std::uint64_t> crystal_ready_at_;
  std::optional<std::uint64_t> pll_ready_at_;
  bool crystal_works_ = true;
  bool pll_works_ = true;
};

}  // namespace dseg::simulator
