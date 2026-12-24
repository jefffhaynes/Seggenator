/// From reset to `main`: the vector table, the start-up code, and the handlers for everything
/// that must not happen.
///
/// The functions here have C linkage or none of C++'s guarantees because the hardware and the
/// linker script are on the other side. Only the firmware build compiles this file.

#include <algorithm>
#include <array>
#include <bit>
#include <cstddef>
#include <cstdint>
#include <utility>

#include "chip/fault_log.hpp"
#include "chip/interrupt_table.hpp"

using dseg::chip::FaultKind;
using dseg::chip::FaultLog;
using dseg::chip::InterruptTable;

extern "C" {

/// The USB stack's interrupt entry.
void dcd_int_handler_fast();

/// Gives variables their initial values. Runs before any of them may be used. The bounds come
/// as arguments because the compiler takes two linker symbols for two different objects, and so
/// for different addresses, which is wrong when a section is empty.
[[gnu::used]] void initialise_memory(const std::uint32_t* data_source, std::uint32_t* data_start,
                                     std::uint32_t* data_end, std::uint32_t* bss_start,
                                     std::uint32_t* bss_end) {
  std::copy_n(data_source, data_end - data_start, data_start);
  std::fill(bss_start, bss_end, 0U);
}

/// The first instruction of the image. The bootloader takes the application for valid only if
/// this is a jump, so it has to stay one, and uncompressed so that the table after it is
/// aligned.
[[gnu::naked, gnu::used, gnu::section(".vectors.entry")]] void image_entry() {
  asm(".option push\n"
      ".option norvc\n"
      "j prepare_core\n"
      ".option pop");
}

/// Sets the core up for C++ and enters `main`, which never returns: the global and stack
/// pointers, the variables, then
///
/// - 0xBC0 (corecfgr) = 0x1F: instruction prefetch and branch prediction on
/// - 0x804 (intsyscr) = 0x3: the hardware saves the caller-saved registers on interrupt entry
///   and restores them on `mret`. Interrupts don't nest: that would take bits 3:2, too
/// - mtvec: the vector table, holding addresses rather than instructions (mode 3)
/// - mstatus = 0x1880: the `mret` below stays in machine mode and turns interrupts on
[[gnu::naked, gnu::used, gnu::section(".text.prepare_core")]] void prepare_core() {
  asm(".option push\n"
      ".option norelax\n"
      "la gp, __global_pointer$\n"
      ".option pop\n"
      "la sp, link_stack_top\n"
      "la a0, link_data_source\n"
      "la a1, link_data_start\n"
      "la a2, link_data_end\n"
      "la a3, link_bss_start\n"
      "la a4, link_bss_end\n"
      "call initialise_memory\n"
      "li t0, 0x1F\n"
      "csrw 0xBC0, t0\n"
      "li t0, 0x3\n"
      "csrw 0x804, t0\n"
      "la t0, image_entry\n"
      "ori t0, t0, 3\n"
      "csrw mtvec, t0\n"
      "li t0, 0x1880\n"
      "csrw mstatus, t0\n"
      "la t0, main\n"
      "csrw mepc, t0\n"
      "mret");
}

/// Records an exception. The stack may be what broke, so this starts a new one.
[[noreturn, gnu::used]] void record_exception(std::uint32_t address, std::uint32_t cause) {
  FaultLog::record_and_restart({
      .kind = FaultKind::Exception,
      .address = address,
      .detail = cause,
  });
}

[[gnu::naked]] void exception_entry() {
  asm("la sp, link_stack_top\n"
      "csrr a0, mepc\n"
      "csrr a1, mcause\n"
      "j record_exception");
}

[[noreturn, gnu::used]] void record_unexpected_interrupt(std::uint32_t cause) {
  FaultLog::record_and_restart({
      .kind = FaultKind::UnexpectedInterrupt,
      .address = 0,
      .detail = cause & 0xFF,
  });
}

[[gnu::naked]] void unexpected_interrupt_entry() {
  asm("la sp, link_stack_top\n"
      "csrr a0, mcause\n"
      "j record_unexpected_interrupt");
}

/// The C library's last resort. Nothing in the firmware calls it on purpose; the C++ library
/// does where it would throw an exception if exceptions were on.
void abort() {
  FaultLog::record_and_restart({
      .kind = FaultKind::Assertion,
      .address = std::bit_cast<std::uint32_t>(__builtin_return_address(0)),
      .detail = 0,
  });
}

}  // extern "C"

/// The C++ library calls this when one of its checks fails, such as an index past the end of a
/// span (`_GLIBCXX_ASSERTIONS` turns the checks on). The library's own version prints a message;
/// the linker takes this one instead.
// NOLINTNEXTLINE(bugprone-std-namespace-modification, cert-dcl58-cpp)
void std::__glibcxx_assert_fail(const char* /*file*/, int line, const char* /*function*/,
                                const char* /*condition*/) noexcept {
  FaultLog::record_and_restart({
      .kind = FaultKind::Assertion,
      .address = std::bit_cast<std::uint32_t>(__builtin_return_address(0)),
      .detail = static_cast<std::uint32_t>(line),
  });
}

namespace {

using Handler = void (*)();

/// The hardware's way into one entry of `InterruptTable`: a function that returns with `mret`.
template <std::size_t kEntry>
class Gate {
 public:
  [[gnu::interrupt]] static void enter() { InterruptTable::kEntries[kEntry].handle(); }
};

/// One handler per interrupt number, for numbers 2 to 103. `image_entry` takes the place of number
/// 0. The chip has no number 1, and the linker script puts the image's length there.
class VectorTable {
 public:
  consteval VectorTable() {
    handlers_.fill(unexpected_interrupt_entry);
    for (const std::size_t number : {kHardFault, kMachineCall, kUserCall, kBreakpoint}) {
      set(number, exception_entry);
    }
    set(kUsbHighSpeed, dcd_int_handler_fast);
    [this]<std::size_t... kEntry>(std::index_sequence<kEntry...>) {
      (set(InterruptTable::kEntries[kEntry].interrupt.number(), Gate<kEntry>::enter), ...);
    }(std::make_index_sequence<InterruptTable::kEntries.size()>{});
  }

 private:
  static constexpr std::size_t kHardFault = 3;
  // Instructions that nothing in the firmware should run.
  static constexpr std::size_t kMachineCall = 5;
  static constexpr std::size_t kUserCall = 8;
  static constexpr std::size_t kBreakpoint = 9;
  static constexpr std::size_t kUsbHighSpeed = 85;

  static constexpr std::size_t kFirst = 2;
  static constexpr std::size_t kLast = 103;

  consteval void set(std::size_t number, Handler handler) { handlers_[number - kFirst] = handler; }

  std::array<Handler, kLast - kFirst + 1> handlers_{};
};

[[gnu::used, gnu::section(".vectors.table")]] constexpr VectorTable kVectors;

}  // namespace
