# probe-hs firmware in C++

This will take the place of the Rust firmware in [`probe-hs`](../probe-hs/) and
[`probe-hs-boot`](../probe-hs-boot/), which stay until it can do everything they do. **It has not run on hardware:** the
first boards haven't arrived. [STYLE.md](STYLE.md) is how the code is written.

| Part | State |
|---|---|
| Start-up, clocks, watchdog, fault log | done |
| SWD and JTAG, 1 kHz to 36 MHz | done |
| CMSIS-DAP v2 over high-speed USB | done |
| Restart into the bootloader through DFU | done |
| Bootloader | to do; the application runs behind the Rust one |
| Trace (SWO), serial port, native protocol | to do |
| Target power and voltage readings | to do |

## Build and test

You need CMake 3.25 and Ninja. The tests also need GCC 13 or later, and Rust for the end-to-end ones.

```sh
cmake -P cmake/get-compiler.cmake   # once: the RISC-V compiler, into .compiler/

cmake --preset chip                 # the image: build/chip/probe-hs.bin
cmake --build --preset chip

cmake --preset host                 # the tests, on this computer
cmake --build --preset host
ctest --preset host

(cd tests/end-to-end && cargo test) # our debugger, driving this firmware
```

To check the style as CI does:

```sh
pip install -r lint-requirements.txt
clang-format --dry-run -Werror $(git ls-files '*.cpp' '*.hpp')
cmake --preset host -DLINT=ON && cmake --build --preset host
cmake --preset chip -DLINT=ON && cmake --build --preset chip
```

The image goes to flash address `0x8000`, after the bootloader, as the Rust one does.

## Layout

Each directory may use the ones above it in this table, and none below.

| `src/` | What is in it |
|---|---|
| `platform/` | `Bus` and `Cpu`: register accesses and special instructions. One version for the chip, one for the simulator |
| `core/` | Small tools that know nothing of the hardware: packet readers and writers |
| `chip/` | Drivers for the CH32V305, its start-up code and linker scripts |
| `board/` | The pin map, what the probe drives when, and its USB identity |
| `debug/` | SWD, JTAG, the debug session, and the CMSIS-DAP commands |
| `usb/` | Descriptors, the CMSIS-DAP interface, and the boundary with TinyUSB |
| `app/` | `main` and the loop that ties it together |

## How it stays up

- **One loop, no threads.** `Application::run` does one thing after another, so nothing needs a lock. Only the USB
  controller's interrupt runs in between, and it only queues events for the loop.
- **A watchdog** that nothing can turn off resets a stuck probe after about two seconds. Code that may take longer than
  a pass of the loop feeds it at each step of real progress, such as one SWD access, and never from inside a wait
  for hardware.
- **Every wait ends**: for the crystal, for SPI, for a target that keeps answering WAIT.
- **A fault is remembered.** An exception, a failed bounds check or an unexpected interrupt is written to the backup
  registers, and the probe restarts. The host reads what happened with the vendor command `0x84`.
- **The target is let go** when a session ends, however it ends, and when USB is unplugged.

## The simulator

The tests don't replace the drivers with fakes. They run the real ones on `ProbeModel` (`tests/simulator`), a model
of the chip's registers and the board's nets, down to the levels on the debug cable. It fails a test when the firmware
does something the hardware would not forgive:

- uses a peripheral whose clock is off, or a register the model doesn't know
- drives a net that a translator or another pin is driving
- runs an SPI with interrupts on or faster than its pins allow, or lets its receive buffer overrun
- leaves the watchdog hungry

A model is only as right as our reading of the datasheet, so passing says nothing about analog behaviour or about
mistakes in that reading. [`docs/probe-hs-bring-up.md`](../../docs/probe-hs-bring-up.md) is for those.

| Tests | What they do |
|---|---|
| `tests/unit` | One class at a time, and 20,000 random packets, with the address and undefined-behaviour sanitizers on |
| `tests/end-to-end` | [`dseg-core`](../../crates/dseg-core) attaches to simulated chips through this firmware, reads and writes their memory at every clock, and programs flash. Over JTAG it scans chains and debugs a RISC-V chip |

## Adding a part

1. Add the registers it uses to the simulator first, as strict as the datasheet.
2. Write the driver in `chip/`, then the feature in the directory it belongs to, as a class that holds its hardware.
3. If it takes the target's lines, make it a member of `Session`'s variant, so that it can't run beside another.
4. If it has a USB interface, add it to `descriptors.cpp`; the build fails if the lengths don't add up.
5. List the source files in `CMakeLists.txt`. Test each class, then the whole path end to end.

## Different from the Rust firmware

On purpose, and all in how it copes with trouble:

- A `DAP_ExecuteCommands` inside another is refused. The Rust version follows them, about 240 deep in one packet,
  which could overflow its stack.
- Repeating an access that is answered WAIT, or a read that waits for a value, stops after half a second, however many
  tries the host allows.
- A host may really send the four requests that `DAP_Info` promises before it reads an answer. The Rust version promises
  four too, but takes one at a time, so a host that sends more first stalls. `dseg-core` is such a host.
- On a full-speed port, such as one behind an old hub, packets are 64 bytes and `DAP_Info` says so. The Rust version
  still promises 512 there, and takes a request over 64 bytes for several.
- nRESET is let go when USB is unplugged or reset, not only the debug lines.
- An SPI that stops answering costs one access instead of hanging the probe.
- `DAP_WriteABORT` over JTAG uses the debug port's ABORT instruction. The Rust version writes to address 0 of DPACC,
  where a JTAG debug port has nothing, so the abort never arrives.
- `DAP_JTAG_IDCODE` finds a device behind others that have an IDCODE. The Rust version takes each of them for one bit
  instead of 32.
- Single bits of JTAG wait at least 62 ns for TDO at any clock, so a long cable costs time and not data.
- An instruction register over 64 bits long is refused in `DAP_JTAG_Configure`.
- `DAP_SWJ_Pins` reports nRESET as the probe drives it. Reading the real level needs the ADC, which comes with the
  voltage readings.
