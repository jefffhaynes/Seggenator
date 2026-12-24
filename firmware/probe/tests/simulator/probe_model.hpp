/// A simulated probe-hs: the chip's registers and the board around them, down to the levels on
/// the debug cable.
///
/// The firmware's real drivers run on it. It is strict where the hardware would be: a register
/// of a peripheral whose clock is off, an unknown register, two outputs fighting over a net, a
/// receive buffer that overruns, or a watchdog that goes hungry all throw `Failure`.

#pragma once

#include <array>
#include <cstdint>
#include <map>
#include <optional>
#include <span>
#include <vector>

#include "chip/clock_tree.hpp"
#include "platform.hpp"
#include "simulator/analog_model.hpp"
#include "simulator/flash_model.hpp"
#include "simulator/gpio_model.hpp"
#include "simulator/interrupt_controller.hpp"
#include "simulator/jtag_target.hpp"
#include "simulator/register_block.hpp"
#include "simulator/serial_model.hpp"
#include "simulator/spi_model.hpp"
#include "simulator/swd_target.hpp"
#include "simulator/timer_model.hpp"
#include "simulator/usb_port.hpp"

namespace dseg::simulator {

class ProbeModel final : public platform::Machine {
 public:
  /// A probe that has just been powered up, with `target` on its cable, or nothing. A target
  /// comes with a supply of 3.3 V of its own.
  explicit ProbeModel(SwdTarget* target = nullptr) : ProbeModel{target, target, nullptr} {}
  explicit ProbeModel(JtagTarget* target) : ProbeModel{target, nullptr, target} {}

  enum class ResetKind : std::uint8_t { PowerOn, Pin, Software, Watchdog };

  /// The probe `before` after a reset, with only what outlives one.
  ProbeModel(const ProbeModel& before, ResetKind kind);

  // platform::Machine
  std::uint32_t read(std::uint32_t address) override;
  void write(std::uint32_t address, std::uint32_t value) override;
  void write_half(std::uint32_t address, std::uint16_t value) override;
  void spin(std::uint32_t iterations) override;
  void set_interrupts_masked(bool masked) override;
  std::uint32_t address_of(std::span<const std::uint8_t> memory) override;
  std::uint32_t writable_address_of(std::span<std::uint8_t> memory) override;
  void library_check_failed() override;
  [[noreturn]] void jump(std::uint32_t address) override;
  [[noreturn]] void halt() override;

  /// How long the target's data takes from the clock edge that calls for it to the probe's
  /// input, in core clock cycles of 6.9 ns: through two translators and the target.
  void set_round_trip(std::uint64_t cycles) { round_trip_ = cycles; }

  /// What the reset status register says about the last start.
  void set_reset_flags(std::uint32_t flags) { reset_flags_ = flags; }

  /// The crystal does not start.
  void break_crystal() { crystal_works_ = false; }

  /// Plugs something into the USB port, which has to outlive this object or be unplugged again
  /// with null.
  void connect_usb(UsbPort* port) { usb_ = port; }

  /// Somebody holds the BOOT button down.
  void hold_boot_button() { boot_button_held_ = true; }

  [[nodiscard]] FlashModel& flash() { return flash_; }

  /// Whether every clock and register that the model has is as a reset leaves it, apart from the
  /// backup registers, the reset flags and the watchdog.
  [[nodiscard]] bool as_after_reset() const;

  /// Both SPIs stop answering.
  void break_spi(SpiModel::Cure cure) {
    spi1_.break_down(cure);
    spi2_.break_down(cure);
  }

  /// Whether an SPI is on.
  [[nodiscard]] bool spi_enabled() const { return spi1_.enabled() || spi2_.enabled(); }

  // The target's other lines. Times are in bits per second, voltages in millivolts.

  /// The target starts to send trace data on SWO, after what it is still sending.
  void send_trace(std::span<const std::uint8_t> bytes, std::uint32_t hz) {
    serial_.trace().target_sends(bytes, hz, now_);
  }
  [[nodiscard]] bool trace_is_arriving() { return serial_.trace().target_is_sending(); }
  /// The same for its serial port.
  void send_serial(std::span<const std::uint8_t> bytes, std::uint32_t hz) {
    serial_.port().target_sends(bytes, hz, now_);
  }
  [[nodiscard]] bool serial_is_arriving() { return serial_.port().target_is_sending(); }
  /// What the target's serial port, set to `hz`, has received since the last call.
  [[nodiscard]] std::vector<std::uint8_t> take_serial(std::uint32_t hz) {
    return serial_.port().take_sent(hz);
  }

  /// Gives the target a supply of its own, or takes it away with 0.
  void set_target_supply(double millivolts) { analog_.set_target_supply(millivolts, now_); }
  /// Shorts the target's supply line to ground, or no longer does.
  void set_shorted(bool shorted) { analog_.set_shorted(shorted, now_); }
  [[nodiscard]] double supply_millivolts() { return analog_.supply_millivolts(now_); }

  /// The ADC stops answering.
  void break_adc() { analog_.break_down(); }

  /// Core clock cycles since power-up.
  [[nodiscard]] std::uint64_t now() const { return now_; }

  /// The longest time that interrupts were masked in one go.
  [[nodiscard]] std::uint64_t longest_masked() const { return longest_masked_; }

  /// The longest time that the watchdog went without food.
  [[nodiscard]] std::uint64_t longest_unfed() const { return longest_unfed_; }

  [[nodiscard]] bool watchdog_running() const { return fed_at_.has_value(); }

  /// Rising edges on the target's SWCLK or TCK.
  [[nodiscard]] std::uint64_t target_clocks() const { return target_clocks_; }

  /// The level of an output or a pulled input, from the chip's side. Pins are named as on the
  /// chip: port 0 is A.
  [[nodiscard]] bool pin_level(unsigned port, unsigned pin) const;
  [[nodiscard]] chip::PinMode pin_mode(unsigned port, unsigned pin) const;

  /// Whether the probe pulls the target's nRESET low.
  [[nodiscard]] bool holds_target_reset() const { return target_reset_; }

  /// Whether the probe drives any of the target's lines, power and reset included.
  [[nodiscard]] bool drives_target() const;

 private:
  enum Port : unsigned { A, B, C, D };

  /// The registers that turn on the clocks of a bus's peripherals and that reset them.
  struct Bus {
    std::uint32_t clocks;
    std::uint32_t resets;
  };
  static constexpr Bus kAhb{.clocks = 0x14, .resets = 0x28};
  static constexpr Bus kApb1{.clocks = 0x1C, .resets = 0x10};
  static constexpr Bus kApb2{.clocks = 0x18, .resets = 0x0C};

  /// A peripheral with a model of its own, and its bit in its bus's registers.
  struct Peripheral {
    std::uint32_t block;
    Bus bus;
    unsigned bit;
    const char* name;
    RegisterBlock& registers;
  };

  ProbeModel(Target* target, SwdTarget* swd, JtagTarget* jtag);

  [[nodiscard]] std::array<Peripheral, 7> list_peripherals();
  /// The registers of the peripheral at `block`, or null if the class handles them itself.
  [[nodiscard]] RegisterBlock* find_peripheral(std::uint32_t block) const;

  /// Moves time along, and the SPIs, the serial ports, the timer, the watchdog and USB with it.
  void advance(std::uint64_t cycles);
  void advance_serial_ports();
  /// Interrupts the program if something asks for it.
  void handle_interrupts();
  /// Tells the target's supply and reset lines what the pins do to them.
  void update_voltages();
  /// Moves time along for a program that polls and does nothing else.
  void advance_idle();
  void feed_watchdog();

  /// Throws if two outputs are on one net, or a sense pin is driven.
  void check_nets() const;
  /// Passes an edge of the probe's SWCLK or TCK on to the target.
  void update_clock();
  /// Passes a change of the target's nRESET on to it.
  void update_reset();

  [[nodiscard]] bool outputs(Port port, unsigned pin) const;
  /// The level of a pin that an SPI drives if the pin is in its alternate mode.
  [[nodiscard]] bool output_level(Port port, unsigned pin, bool spi_level) const;
  [[nodiscard]] bool clock_net() const;
  /// The probe's side of the translator for SWDIO and TMS.
  [[nodiscard]] bool data_net() const;
  /// TDI, from the probe.
  [[nodiscard]] bool jtag_in_net() const;
  /// TDO, from the target.
  [[nodiscard]] bool jtag_out_net() const;
  /// The level the probe drives the target's SWDIO to, if it does.
  [[nodiscard]] std::optional<bool> probe_drives_data() const;
  [[nodiscard]] std::uint32_t input_levels(Port port) const;

  [[nodiscard]] bool clocked(std::uint32_t bus_register, unsigned bit) const;
  void require_clock(std::uint32_t bus_register, unsigned bit, const char* name) const;
  [[nodiscard]] std::uint32_t read_clock_controller(std::uint32_t offset) const;
  void write_clock_controller(std::uint32_t offset, std::uint32_t value);
  void write_checksum_unit(std::uint32_t offset, std::uint32_t value);
  /// Throws unless an erasure or a programming of flash could start now.
  void check_flash_conditions() const;

  static constexpr std::uint32_t kAccessCycles = 4;
  static constexpr std::uint32_t kSpinCycles = 3;
  /// The internal oscillator runs, and so do the clocks of flash and RAM.
  static constexpr std::array<std::uint32_t, 16> kClockControllerReset{0x83, 0, 0, 0, 0, 0x14};

  static constexpr std::uint64_t kPclk1Cycles =
      chip::ClockTree::kHclkHz / chip::ClockTree::kPclk1Hz;
  static constexpr std::uint64_t kPclk2Cycles =
      chip::ClockTree::kHclkHz / chip::ClockTree::kPclk2Hz;

  /// The target, and again as the wire it speaks.
  Target* target_ = nullptr;
  SwdTarget* swd_ = nullptr;
  JtagTarget* jtag_ = nullptr;
  std::uint64_t now_ = 0;

  std::array<GpioModel, 4> ports_;
  SpiModel spi1_{kPclk2Cycles};
  SpiModel spi2_{kPclk1Cycles};
  SerialModel serial_;
  AnalogModel analog_;
  TimerModel timer_;
  InterruptController interrupts_{serial_.dma1(), serial_.dma2(), timer_};
  UsbPort* usb_ = nullptr;
  std::array<Peripheral, 7> peripherals_{list_peripherals()};
  /// Inside an interrupt handler, which no other interrupt can interrupt.
  bool handling_interrupts_ = false;
  FlashModel flash_;
  std::uint32_t checksum_ = 0xFFFF'FFFF;
  /// The clock controller, one word per register.
  std::array<std::uint32_t, 16> clock_controller_ = kClockControllerReset;
  std::uint32_t reset_flags_ = 0;
  bool crystal_works_ = true;
  bool boot_button_held_ = false;
  bool cycle_counter_running_ = false;
  /// Reads of the cycle counter or the flash status since any other access: a program doing nothing
  /// but waiting.
  std::uint32_t idle_polls_ = 0;

  std::uint32_t power_control_ = 0;
  std::map<std::uint32_t, std::uint32_t> backup_;

  std::optional<std::uint64_t> fed_at_;
  std::uint32_t watchdog_key_ = 0;
  std::uint64_t longest_unfed_ = 0;

  std::optional<std::uint64_t> masked_at_;
  std::uint64_t longest_masked_ = 0;

  /// Since when the output pin has worked against U5, through the resistor between them.
  std::optional<std::uint64_t> fighting_since_;

  bool target_reset_ = false;
  bool target_clock_ = true;
  std::uint64_t target_clocks_ = 0;
  std::uint64_t round_trip_ = 3;
  /// The target's level before its last change, which the probe still sees until the round trip
  /// is over.
  std::optional<bool> previous_data_;
  /// TDO's level since the last falling edge of TCK, and the one before.
  bool jtag_out_ = true;
  bool previous_jtag_out_ = true;
  std::uint64_t data_changes_at_ = 0;

  bool reset_requested_ = false;
};

}  // namespace dseg::simulator
