# C++ style

The firmware is modern C++ for a small chip. That means four things, and they win where a rule below disagrees:

1. Objects own the hardware and keep their insides to themselves.
2. There are no C-style functions.
3. Views such as `std::span` take the place of pointers with lengths, where they make the code clearer.
4. Nothing costs more than it has to: no exceptions, no heap, no run-time type information.

`clang-format`, `clang-tidy` and the compiler's warnings enforce what they can, and CI fails on any of them. The
rules marked ✔ are checked that way.

## Encapsulation

- **Every function belongs to a type.** ✔
- **`static` is for functions that compute something**, such as `Swd::parity`, and for the few pieces of hardware that
  nobody holds because everybody needs them, such as `Watchdog` and `Reset`. A function that touches hardware that
  somebody holds is a member of the object that holds it, whether or not it uses the object's data. Then nobody can
  call it without having the object.
- **A class with rules to keep has no public data.** ✔ A plain `struct` whose members can take any value, such as
  `SwdOptions`, is fine.
- **Hold a resource by holding an object.** `Swd` owns the target's debug lines, and its destructor lets them go.
  `InterruptLock` masks interrupts for as long as it lives. There is no `init` or `close` to forget.
- **`const` says that the hardware stays as it is.** An object that owns hardware marks a function `const` only if it
  leaves that hardware alone or just reads it. A handle, such as `Register`, `Pin` or `Spi`, only names a piece of
  hardware, as a pointer does. Handles are constants, and all their functions are `const`.
- **Make a wrong state impossible to write.** The active wire is a `std::variant`, so there is no SWD engine to call
  when there is no SWD session.
- A `.cpp` file keeps its registers, constants and helper classes in an anonymous namespace. ✔
- **What both images need is written once.** The bootloader uses the same drivers, USB descriptors and USB callbacks as
  the application. It adds only what it does differently, in `boot/`.

## C++ for a small chip

- **C++23, without exceptions, run-time type information or a heap.** ✔ The compiler's flags leave the first two
  out, and the linker script refuses an image that can allocate memory.
- **Errors are values.** Return a `bool` if there is no other result, `std::optional` if there is a result and one way
  not to get it, and `std::expected` or an enum if the caller needs to know why. Mark all of them `[[nodiscard]]`. ✔
- **Let the compiler do the work.** The USB descriptors, pin settings and vector table are computed at build time.
  A static object has a constant initial value; the linker script refuses one with a constructor to run. ✔
- **An abstraction may cost nothing in a hot path.** SWD at 36 MHz leaves 32 core cycles for a byte. Look at the
  disassembly after changing `Spi` or `Swd`.
- Virtual functions, `std::function`, `<iostream>` and `<format>` are for tests. No function may use more than
  512 bytes of the 4 KiB stack. ✔
- **Every wait has an end.** Use `Deadline` or `BoundedPoll` for something that may never happen, and the clock's own
  `wait` for a time that has to pass: it keeps the watchdog fed.

## Spans and other views

- A function that reads or fills a run of values takes a `std::span`; one that only reads takes
  `std::span<const T>`. Text is a `std::string_view`. A pointer with a length appears nowhere but at the edge with C.
- A span is a parameter or a local variable. An object that keeps one says who has to outlive whom.
- One value is a value or a reference, not a span of one. A fixed-size table is a `std::array`.
- Packets are read with `ByteReader` and written with `ByteWriter`, which can't leave the packet. The library's
  bounds checks are on in the shipped firmware: a bad index resets the probe and is reported afterwards.

## Hardware

- Drivers reach registers through `Register<Fields>`, where `Fields` is a struct with every bit named. `RawRegister` is
  for words without fields: a number, or one bit for each of many equal things. `Bus` and `Cpu` in `platform.hpp` are
  the only code that touches the chip, which is what lets the drivers run on a PC.
- Pins are named once, in `board/pins.hpp`. Whoever sets up several at once names them too, through `PinBank`.
- Units are in the type (`std::chrono`) or the name (`clock_hz`).

## Where C is unavoidable

Three places need C functions or casts, and nothing of theirs leaks out:

| File | Why |
|---|---|
| `chip/startup.cpp` | The chip and the linker script start here, before there is any C++ to speak of |
| `usb/stack.cpp`, `usb/control_answer.hpp`, and `tinyusb.cpp` and `tinyusb/` in `usb/` and `boot/` | [TinyUSB](https://github.com/hathach/tinyusb) is a C library that finds our callbacks by name |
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
