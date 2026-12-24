# probe-hs firmware in C++

This will take the place of the Rust firmware in [`probe-hs`](../probe-hs/) and
[`probe-hs-boot`](../probe-hs-boot/), which stay until it can do everything they do. **It has not run on hardware:** the
first boards haven't arrived. [STYLE.md](STYLE.md) is how the code is written.

| Part | State |
|---|---|
| Start-up, clocks, watchdog, fault log | done |
| SWD up to 36 MHz and JTAG up to 18 MHz, down to 1 kHz | done |
| CMSIS-DAP v2 over high-speed USB | done |
| Restart into the bootloader through DFU | done |
| Bootloader: updates over USB, image check, a way out when the application keeps failing | done |
| Trace (SWO), serial port, native protocol | to do |
| Target power and voltage readings | to do |

## Build and test

You need CMake 3.25 and Ninja. The tests also need GCC 13 or later, and Rust for the end-to-end ones.

```sh
cmake -P cmake/get-compiler.cmake   # once: the RISC-V compiler, into .compiler/

cmake --preset chip                 # the images: build/chip/probe-hs.bin and probe-hs-boot.bin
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

`probe-hs-boot.bin` goes to flash address `0x0000` through the test pads, once. `probe-hs.bin` goes to `0x8000`, best
through the bootloader:

```sh
dfu-util -d 1209:0001,1209:0002 -D build/chip/probe-hs.bin
```

Either image works with the Rust firmware's other half.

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
| `boot/` | The bootloader, a program of its own. It uses `platform/`, `core/`, `chip/` and `board/` |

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

## The bootloader

It runs at every reset, from the first 32 KiB of flash, and starts the application unless there is a reason to stay.
When it stays, the blue LED is on, and `dfu-util -l` shows the reason in the interface's name:

| Name | Why |
|---|---|
| `Application (update asked for)` | The application restarted into it, for `dfu-util` or vendor command `0x82` |
| `Application (BOOT held down)` | The button was down when the probe was plugged in |
| `Application (there is none)` | Flash is empty at `0x8000`, or holds something else |
| `Application (damaged)` | The application doesn't match the length and checksum noted when it was written |
| `Application (keeps failing)` | It went down three times in a row, each time within 10 seconds of starting (the Rust application: at any time). Replugging the probe gives it another chance |

- **Any `.bin` of the application works.** The bootloader itself notes the length and checksum, in the last 256 bytes
  of flash. It refuses a file that doesn't begin like an application, before it touches the old one.
- **Pulling the plug is safe at any point of an update.** The first page of the application is written last, so what
  is there either is complete or doesn't start.
- **It restarts into the new application** two seconds after an update.
- **It can't be overwritten.** The flash driver has no way to name the bootloader's addresses, and at the end of the
  first update the bootloader write-protects itself in the chip's option bytes.

Two things to know when you write flash through the test pads:

- **The application, after an update over USB:** the note about the old one stays behind, so the bootloader calls the
  new one damaged. Load it once more over USB, or erase the chip first and write both images.
- **The bootloader, once it is write-protected:** `wlink flash` lifts the protection by itself. On a Raspberry Pi,
  `./flash.sh -w +ff00 0x1ffff808 -b` in [`pi-funprog`](../pi-funprog/) should; that comes from reading `minichlink`'s
  source and hasn't been tried. The next update over USB puts the protection back.

## The simulator

The tests don't replace the drivers with fakes. They run the real ones on `ProbeModel` (`tests/simulator`), a model
of the chip's registers and the board's nets, down to the levels on the debug cable. It fails a test when the firmware
does something the hardware would not forgive:

- uses a peripheral whose clock is off, or a register the model doesn't know
- drives a net that a translator or another pin is driving
- runs an SPI with interrupts on or faster than its pins allow, or lets its receive buffer overrun
- leaves the watchdog hungry
- changes flash out of order, without erasing it first, at too high a clock, or while reading from it

A model is only as right as our reading of the datasheet, so passing says nothing about analog behaviour or about
mistakes in that reading. [`docs/probe-hs-bring-up.md`](../../docs/probe-hs-bring-up.md) is for those.

| Tests | What they do |
|---|---|
| `tests/unit` | One class at a time, and 20,000 random packets, with the address and undefined-behaviour sanitizers on |
| `tests/boot` | The bootloader through resets, updates from a simulated USB host, and a power cut at every flash operation of an update |
| `tests/end-to-end` | [`dseg-core`](../../crates/dseg-core) attaches to simulated chips through this firmware, reads and writes their memory at every clock, and programs flash. Over JTAG it scans chains and debugs a RISC-V chip |

## Adding a part

1. Add the registers it uses to the simulator first, as strict as the datasheet.
2. Write the driver in `chip/`, then the feature in the directory it belongs to, as a class that holds its hardware.
3. If it takes the target's lines, make it a member of `Session`'s variant, so that it can't run beside another.
4. If it has a USB interface, add it to `descriptors.cpp`; the build fails if the lengths don't add up.
5. List the source files in `CMakeLists.txt`. Test each class, then the whole path end to end.

## Different from the Rust firmware

On purpose, and nearly all in how it copes with trouble:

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
- The bootloader checks the whole application before each start, not only its first words, and gives up on one that
  keeps failing.
- The bootloader restarts the probe after an update. The Rust one waits to be replugged.
- The application may be 256 bytes shorter, 98,048 in all, because the last page of flash is the bootloader's.
