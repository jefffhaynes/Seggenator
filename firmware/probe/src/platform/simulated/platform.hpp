/// The PC's stand-in for the chip: every register access and every busy-wait goes to the
/// `Machine` a test has installed.
///
/// The interface matches `platform/ch32v305/platform.hpp`, which the firmware build uses.

#pragma once

#include <cstdint>
#include <span>
#include <utility>

namespace dseg::platform {

/// What a simulated chip has to provide.
class Machine {
 public:
  Machine() = default;
  Machine(const Machine&) = delete;
  Machine& operator=(const Machine&) = delete;
  virtual ~Machine() = default;

  virtual std::uint32_t read(std::uint32_t address) = 0;
  virtual void write(std::uint32_t address, std::uint32_t value) = 0;
  virtual void write_half(std::uint32_t address, std::uint16_t value) = 0;
  virtual void spin(std::uint32_t iterations) = 0;
  virtual void set_interrupts_masked(bool masked) = 0;
  /// Gives memory an address on the simulated chip, for the peripherals that reach it by
  /// themselves.
  virtual std::uint32_t address_of(std::span<const std::uint8_t> memory) = 0;
  virtual std::uint32_t writable_address_of(std::span<std::uint8_t> memory) = 0;
  /// A C library that the firmware uses has found one of its own checks to fail.
  virtual void library_check_failed() = 0;
  /// The firmware has started the program at `address`. Must not return.
  [[noreturn]] virtual void jump(std::uint32_t address) = 0;
  /// The firmware has asked for a reset and stopped. Must not return.
  [[noreturn]] virtual void halt() = 0;
};

/// Makes `machine` the chip that this thread's firmware code runs on, for as long as the
/// object lives.
class InstalledMachine {
 public:
  explicit InstalledMachine(Machine& machine) { current_ = &machine; }
  ~InstalledMachine() { current_ = previous_; }
  InstalledMachine(const InstalledMachine&) = delete;
  InstalledMachine& operator=(const InstalledMachine&) = delete;

  /// The chip in use. Throws if there is none, which is a mistake in the test.
  static Machine& current();

 private:
  static constinit thread_local Machine* current_;
  Machine* previous_ = current_;
};

/// A static object of which each chip has its own. Each thread runs one simulated chip.
template <typename Object>
class PerChip {
 public:
  static inline constinit thread_local Object object{};
};

class Bus {
 public:
  [[nodiscard]] static std::uint32_t read(std::uint32_t address) {
    return InstalledMachine::current().read(address);
  }
  static void write(std::uint32_t address, std::uint32_t value) {
    InstalledMachine::current().write(address, value);
  }
  static void write_half(std::uint32_t address, std::uint16_t value) {
    InstalledMachine::current().write_half(address, value);
  }
  [[nodiscard]] static std::uint32_t address_of(std::span<const std::uint8_t> memory) {
    return InstalledMachine::current().address_of(memory);
  }
  [[nodiscard]] static std::uint32_t writable_address_of(std::span<std::uint8_t> memory) {
    return InstalledMachine::current().writable_address_of(memory);
  }
};

class Cpu {
 public:
  static void spin(std::uint32_t iterations) { InstalledMachine::current().spin(iterations); }

  [[nodiscard]] static std::uint32_t mask_interrupts() {
    const bool was_masked = masked_;
    masked_ = true;
    InstalledMachine::current().set_interrupts_masked(true);
    return was_masked ? 0 : 1;
  }

  static void restore_interrupts(std::uint32_t previous) {
    if (previous != 0) {
      masked_ = false;
      InstalledMachine::current().set_interrupts_masked(false);
    }
  }

  static void synchronize_memory() {}

  static void library_check_failed() { InstalledMachine::current().library_check_failed(); }

  [[noreturn]] static void jump(std::uint32_t address) {
    InstalledMachine::current().jump(address);
    std::unreachable();
  }

  [[noreturn]] static void halt() {
    InstalledMachine::current().halt();
    std::unreachable();
  }

 private:
  static constinit thread_local bool masked_;
};

}  // namespace dseg::platform
