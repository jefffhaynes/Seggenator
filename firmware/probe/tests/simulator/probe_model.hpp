/// A simulated probe-hs: the chip's registers and the board around them, down to the levels on
/// the debug cable.
///
/// The firmware's real drivers run on it. It is strict where the hardware would be: a register
/// of a peripheral whose clock is off, an unknown register, two outputs fighting over a net, a
/// receive buffer that overruns, or a watchdog that goes hungry all throw `Failure`.

#pragma once

#include <array>
#include <chrono>
#include <cstdint>
#include <map>
#include <optional>
#include <span>
#include <vector>

#include "platform.hpp"
#include "simulator/analog_model.hpp"
#include "simulator/clock_model.hpp"
#include "simulator/delayed_line.hpp"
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
#include "simulator/watchdog_model.hpp"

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
  /// input: through two translators and the target.
  void set_round_trip(std::chrono::nanoseconds time) { round_trip_ = time; }

  /// What the reset status register says about the last start.
  void set_reset_flags(std::uint32_t flags) { reset_flags_ = flags; }

  /// The crystal does not start.
  void break_crystal() { clocks_.break_crystal(); }
  /// The PLL does not lock.
  void break_pll() { clocks_.break_pll(); }

  /// How fast everything runs.
  [[nodiscard]] const ClockModel& clocks() const { return clocks_; }

  /// The host is about to ask for something that the USB stack refuses by failing one of its
  /// checks. Everywhere else that is the firmware's mistake.
  void expect_library_refusal() { library_may_refuse_ = true; }

  /// Plugs something into the USB port, which has to outlive this object or be unplugged again
  /// with null.
  void connect_usb(UsbPort* port) { usb_ = port; }

  /// Somebody holds the BOOT button down.
  void hold_boot_button() { boot_button_held_ = true; }

  [[nodiscard]] FlashModel& flash() { return flash_; }

  /// Whether every clock and register that the model has is as a reset leaves it, apart from the
  /// backup registers, the reset flags and the watchdog.
  [[nodiscard]] bool as_after_reset() const;

  /// Both SPIs stop answering, once each has sent `bytes` more.
  void break_spi(SpiModel::Cure cure, unsigned bytes = 0) {
    spi1_.break_down(cure, bytes);
    spi2_.break_down(cure, bytes);
  }

  /// Whether an SPI is on.
  [[nodiscard]] bool spi_enabled() const { return spi1_.enabled() || spi2_.enabled(); }

  // The target's other lines. Times are in bits per second, voltages in millivolts.

  /// The target starts to send trace data on SWO, after what it is still sending.
  void send_trace(std::span<const std::uint8_t> bytes, std::uint32_t hz) {
    serial_.trace().target_sends(bytes, {.hz = hz}, now_);
  }
  [[nodiscard]] bool trace_is_arriving() { return serial_.trace().target_is_sending(); }
  /// The same for its serial port.
  void send_serial(std::span<const std::uint8_t> bytes, const UartModel::Format& format) {
    serial_.port().target_sends(bytes, format, now_);
  }
  void send_serial(std::span<const std::uint8_t> bytes, std::uint32_t hz) {
    send_serial(bytes, UartModel::Format{.hz = hz});
  }
  [[nodiscard]] bool serial_is_arriving() { return serial_.port().target_is_sending(); }
  /// Whether the probe sends to it.
  [[nodiscard]] bool serial_is_leaving() { return serial_.port().probe_is_sending(); }
  /// What the target's serial port, set to `format`, has received since the last call.
  [[nodiscard]] std::vector<std::uint8_t> take_serial(const UartModel::Format& format) {
    return serial_.port().take_sent(format);
  }
  [[nodiscard]] std::vector<std::uint8_t> take_serial(std::uint32_t hz) {
    return take_serial(UartModel::Format{.hz = hz});
  }

  /// Gives the target a supply of its own, or takes it away with 0.
  void set_target_supply(double millivolts) { analog_.set_target_supply(millivolts, now_); }
  /// Shorts the target's supply line to ground, or no longer does.
  void set_shorted(bool shorted) { analog_.set_shorted(shorted, now_); }
  [[nodiscard]] double supply_millivolts() { return analog_.supply_millivolts(now_); }

  /// The ADC stops answering.
  void break_adc() { analog_.break_down(); }

  /// The chip's voltage reference, which is 1,200 mV on a chip like any other.
  void set_reference(double millivolts) { analog_.set_reference(millivolts); }

  /// Core clock cycles since power-up.
  [[nodiscard]] std::uint64_t now() const { return now_; }

  /// The longest time that interrupts were masked in one go.
  [[nodiscard]] std::uint64_t longest_masked() const { return longest_masked_; }

  /// The longest time that the watchdog went without food.
  [[nodiscard]] std::uint64_t longest_unfed() const { return watchdog_.longest_unfed(); }

  [[nodiscard]] bool watchdog_running() const { return watchdog_.running(); }

  /// Rising edges on the target's SWCLK or TCK.
  [[nodiscard]] std::uint64_t target_clocks() const { return target_clocks_; }

  /// The level of an output or a pulled input, from the chip's side. Pins are named as on the
  /// chip: port 0 is A.
  [[nodiscard]] bool pin_level(unsigned port, unsigned pin) const;
  [[nodiscard]] chip::PinMode pin_mode(unsigned port, unsigned pin) const;

  /// How long the probe pulled the target's nRESET low the last time, in core clock cycles.
  [[nodiscard]] std::uint64_t last_target_reset() const { return last_target_reset_; }

  /// Whether the probe pulls the target's nRESET low.
  [[nodiscard]] bool holds_target_reset() const { return target_reset_; }

  /// Whether the probe drives any of the target's lines, power and reset included.
  [[nodiscard]] bool drives_target() const;

 private:
  enum Port : unsigned { A, B, C, D };

  using Bus = ClockModel::Bus;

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

  /// Throws if two outputs are on one net, or a sense pin is driven.
  void check_nets() const;
  /// Throws if the probe and the target both drive SWDIO.
  void check_data_direction() const;
  /// Passes an edge of the probe's SWCLK or TCK on to the target.
  void update_clock();
  /// Passes a change of the target's nRESET on to it.
  void update_reset();
  /// Passes what the target drives now on to the probe's inputs.
  void update_target_lines();
  /// What the SPIs read at this moment.
  [[nodiscard]] bool sample_data();
  [[nodiscard]] bool sample_jtag_out();

  [[nodiscard]] bool outputs(Port port, unsigned pin) const;
  /// The level of a pin that an SPI drives if the pin is in its alternate mode.
  [[nodiscard]] bool output_level(Port port, unsigned pin, bool spi_level) const;
  [[nodiscard]] bool clock_net() const;
  /// Whether the probe's translator passes SWDIO on to the target.
  [[nodiscard]] bool data_towards_target() const;
  /// The probe's side of the translator for SWDIO and TMS.
  [[nodiscard]] bool data_net() const;
  /// TDI, from the probe.
  [[nodiscard]] bool jtag_in_net() const;
  /// TDO, from the target.
  [[nodiscard]] bool jtag_out_net() const;
  /// The level the probe drives the target's SWDIO to, if it does.
  [[nodiscard]] std::optional<bool> probe_drives_data() const;
  [[nodiscard]] std::uint32_t input_levels(Port port) const;

  void require_clock(Bus bus, unsigned bit, const char* name) const;
  /// The register that resets a bus's peripherals.
  [[nodiscard]] static std::uint32_t reset_register(Bus bus);
  void write_clock_controller(std::uint32_t offset, std::uint32_t value);
  void write_checksum_unit(std::uint32_t offset, std::uint32_t value);
  /// Throws unless an erasure or a programming of flash could start now.
  void check_flash_conditions() const;
  /// Throws if the core is too fast for what is read or written at flash's own speed.
  void require_flash_speed() const;

  static constexpr std::uint32_t kAccessCycles = 4;
  static constexpr std::uint32_t kSpinCycles = 3;

  /// The target, and again as the wire it speaks.
  Target* target_ = nullptr;
  SwdTarget* swd_ = nullptr;
  JtagTarget* jtag_ = nullptr;
  std::uint64_t now_ = 0;

  std::array<GpioModel, 4> ports_;
  ClockModel clocks_;
  WatchdogModel watchdog_{clocks_};
  SpiModel spi1_{clocks_, Bus::Apb2};
  SpiModel spi2_{clocks_, Bus::Apb1};
  SerialModel serial_{clocks_};
  AnalogModel analog_{clocks_};
  TimerModel timer_{clocks_, Bus::Apb1};
  InterruptController interrupts_{serial_.dma1(), serial_.dma2(), timer_};
  UsbPort* usb_ = nullptr;
  bool library_may_refuse_ = false;
  std::array<Peripheral, 7> peripherals_{list_peripherals()};
  /// Inside an interrupt handler, which no other interrupt can interrupt.
  bool handling_interrupts_ = false;
  FlashModel flash_;
  std::uint32_t checksum_ = 0xFFFF'FFFF;
  std::uint32_t reset_flags_ = 0;
  bool boot_button_held_ = false;
  /// Since when the pull-up on the BOOT button's pin has been on.
  std::optional<std::uint64_t> button_pulled_since_;
  bool cycle_counter_running_ = false;
  /// Reads of the cycle counter or the flash status since any other access: a program doing nothing
  /// but waiting.
  std::uint32_t idle_polls_ = 0;

  std::uint32_t power_control_ = 0;
  std::map<std::uint32_t, std::uint32_t> backup_;

  std::optional<std::uint64_t> masked_at_;
  std::uint64_t longest_masked_ = 0;

  /// Since when the output pin has worked against U5, through the resistor between them.
  std::optional<std::uint64_t> fighting_since_;

  bool target_reset_ = false;
  std::uint64_t target_reset_at_ = 0;
  std::uint64_t last_target_reset_ = 0;
  bool target_clock_ = true;
  std::uint64_t target_clocks_ = 0;
  std::chrono::nanoseconds round_trip_{20};
  /// SWDIO as the target drives it, and TDO, both at the probe's end.
  DelayedLine swd_data_;
  DelayedLine jtag_out_;

  bool reset_requested_ = false;
};

}  // namespace dseg::simulator
