# C++ style

Jeff's brief, in his words:

> Let's move the firmware to modern C++ with judicious use of span. No C-style functions for us.

> When I say modern C++, I don't mean exceptions, etc., I mean C++ optimized for embedded use, with good
> encapsulation, etc.

The rest of this page is how the code reads that brief. The brief wins where the two disagree.

`clang-format`, `clang-tidy` and the compiler's warnings enforce what they can, and CI fails on any of them. The
rules marked ✔ are checked that way.

## Encapsulation

- **Every function belongs to a type.** ✔ A function that needs no state is a `static` member of the type it is
  about, such as `Swd::parity`.
- **A class with rules to keep has no public data.** ✔ A plain `struct` whose members can take any value, such as
  `SwdOptions`, is fine.
- **Hold a resource by holding an object.** `Swd` owns the target's debug lines, and its destructor lets them go.
  `InterruptLock` masks interrupts for as long as it lives. There is no `init` or `close` to forget.
- **Make a wrong state impossible to write.** The active wire is a `std::variant`, so there is no SWD engine to call
  when there is no SWD session.
- A `.cpp` file keeps its registers, constants and helper classes in an anonymous namespace. ✔

## C++ for a small chip

- **C++23, without exceptions, run-time type information or a heap.** ✔ The compiler's flags leave the first two
  out, and nothing in the image refers to an allocator.
- **Errors are values.** Return `std::expected`, an enum or a `bool`, marked `[[nodiscard]]`. ✔
- **Let the compiler do the work.** The USB descriptors, pin settings and vector table are computed at build time.
  A static object has a constant initial value; the linker script refuses one with a constructor to run. ✔
- **An abstraction may cost nothing in a hot path.** SWD at 36 MHz leaves 32 core cycles for a byte. Look at the
  disassembly after changing `Spi` or `Swd`.
- Virtual functions, `std::function`, `<iostream>` and `<format>` are for tests. No function may use more than
  512 bytes of the 4 KiB stack. ✔
- **Every wait has an end.** Use `Deadline` or `BoundedPoll`, and `Watchdog::wait` for anything over a few
  milliseconds.

## Spans and other views

- A function that reads or fills a run of values takes a `std::span`; one that only reads takes
  `std::span<const T>`. Text is a `std::string_view`. A pointer with a length appears nowhere but at the edge with C.
- A span is a parameter or a local variable. An object that keeps one says who has to outlive whom.
- One value is a value or a reference, not a span of one. A fixed-size table is a `std::array`.
- Packets are read with `ByteReader` and written with `ByteWriter`, which can't leave the packet. The library's
  bounds checks are on in the shipped firmware: a bad index resets the probe and is reported afterwards.

## Hardware

- Drivers reach registers through `Register<Fields>`, where `Fields` is a struct with every bit named. `Bus` and `Cpu`
  in `platform.hpp` are the only code that touches the chip, which is what lets the drivers run on a PC.
- Pins are named once, in `board/pins.hpp`.
- Units are in the type (`std::chrono`) or the name (`clock_hz`).

## Where C is unavoidable

Three places need C functions or casts, and nothing of theirs leaks out:

| File | Why |
|---|---|
| `chip/startup.cpp` | The chip and the linker script start here, before there is any C++ to speak of |
| `usb/tinyusb.cpp`, `usb/tinyusb/`, `boot/tinyusb.cpp`, `boot/tinyusb/` | [TinyUSB](https://github.com/hathach/tinyusb) is a C library that finds our callbacks by name |
| `platform/ch32v305/platform.hpp` | A register is a number turned into a pointer, and some instructions have no C++ |

A `NOLINT` names the check it silences, next to a comment that says why.

## Names and comments

| What | Looks like |
|---|---|
| Types, enumerators | `ByteReader`, `Ack::Fault` |
| Functions, variables | `set_clock`, `half_clock` |
| Private data | `sampling_` |
| Constants | `kPacketSize` |
| Files | `byte_io.hpp`, after the main type in them |

Use whole words. A comment says what the code can't: why, what the hardware demands, what a caller must keep to. It
has to make sense to someone who sees only that file.
