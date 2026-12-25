/// The chip itself: volatile register accesses and the few operations that need an
/// instruction C++ has no expression for.
///
/// Everything above this file reaches the hardware only through `Bus` and `Cpu`. The PC build
/// takes the same two classes from `platform/simulated`, which is what lets the drivers, not
/// only the protocol code, run in tests.

#pragma once

#include <cstdint>
#include <span>

namespace dseg::platform {

/// A static object of which each chip has its own. Here that is any static object; on a PC,
/// several simulated chips run at the same time.
template <typename Object>
class PerChip {
 public:
  static inline constinit Object object{};
};

/// Register and flash accesses: words, except where the hardware takes nothing but half-words.
/// This is the only place that makes a pointer from a number, or a number from a pointer.
class Bus {
 public:
  // NOLINTBEGIN(cppcoreguidelines-pro-type-reinterpret-cast, performance-no-int-to-ptr)
  [[nodiscard, gnu::always_inline]] static std::uint32_t read(std::uint32_t address) {
    return *reinterpret_cast<const volatile std::uint32_t*>(address);
  }

  [[gnu::always_inline]] static void write(std::uint32_t address, std::uint32_t value) {
    *reinterpret_cast<volatile std::uint32_t*>(address) = value;
  }

  [[gnu::always_inline]] static void write_half(std::uint32_t address, std::uint16_t value) {
    *reinterpret_cast<volatile std::uint16_t*>(address) = value;
  }

  /// Where a peripheral that reaches memory by itself finds `memory`.
  [[nodiscard]] static std::uint32_t address_of(std::span<const std::uint8_t> memory) {
    return reinterpret_cast<std::uint32_t>(memory.data());
  }
  /// The same for memory that the peripheral writes to.
  [[nodiscard]] static std::uint32_t writable_address_of(std::span<std::uint8_t> memory) {
    return reinterpret_cast<std::uint32_t>(memory.data());
  }
  // NOLINTEND(cppcoreguidelines-pro-type-reinterpret-cast, performance-no-int-to-ptr)
};

/// Core operations.
class Cpu {
 public:
  /// Busy-waits for `iterations` passes of a three-instruction loop.
  [[gnu::always_inline]] static void spin(std::uint32_t iterations) {
    if (iterations == 0) {
      return;
    }
    asm volatile(
        "1: nop\n"
        "   addi %0, %0, -1\n"
        "   bnez %0, 1b"
        : "+r"(iterations));
  }

  /// Masks interrupts and returns the state `restore_interrupts` puts back. The barrier makes
  /// sure that no interrupt is taken after this returns, as WCH's own code does.
  [[nodiscard, gnu::always_inline]] static std::uint32_t mask_interrupts() {
    std::uint32_t previous = 0;
    asm volatile(
        "csrrc %0, 0x800, %1\n"
        "fence.i"
        : "=r"(previous)
        : "r"(kInterruptEnable)
        : "memory");
    return previous & kInterruptEnable;
  }

  [[gnu::always_inline]] static void restore_interrupts(std::uint32_t previous) {
    asm volatile("csrs 0x800, %0" : : "r"(previous) : "memory");
  }

  /// Makes memory that a peripheral reads or writes by itself agree with what the program has
  /// written, and the program read again what it may have kept in registers.
  [[gnu::always_inline]] static void synchronize_memory() { asm volatile("fence" : : : "memory"); }

  /// A C library's way to stop where one of its own checks has failed, for somebody who has a
  /// debugger on the program. Here it does nothing, and the library goes on to return an error.
  static void library_check_failed() {}

  /// Leaves this program for the one that starts at `address`. The barrier drops instructions
  /// that the core has fetched ahead.
  [[noreturn]] static void jump(std::uint32_t address) {
    asm volatile(
        "fence.i\n"
        "jr %0"
        :
        : "r"(address)
        : "memory");
    __builtin_unreachable();
  }

  /// Stops here for good, for the instant between asking for a reset and getting it.
  [[noreturn]] static void halt() {
    while (true) {
      asm volatile("nop");
    }
  }

 private:
  /// The interrupt enable bit of the core's `gintenr` register (CSR 0x800).
  static constexpr std::uint32_t kInterruptEnable = 0x8;
};

}  // namespace dseg::platform
