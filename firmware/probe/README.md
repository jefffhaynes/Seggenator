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
| Trace (SWO) up to 4.5 Mbit/s, through commands and on an endpoint of its own | done; UART encoding only, as in Rust |
| Serial port to the target, 550 bit/s to 2.25 Mbit/s: 8 data bits, odd, even or no parity, one or two stop bits | done |
| dseg's own protocol | done |
| Target power and voltage readings | done |
| Bootloader: updates over USB, image check, a way out when the application keeps failing | done |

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

The Rust bootloader starts this application too, but this bootloader refuses the Rust application, which doesn't say
how long it is.

## Layout

Each directory may use the ones above it in this table, and none below.

| `src/` | What is in it |
|---|---|
| `platform/` | `Bus` and `Cpu`: register accesses and special instructions. One version for the chip, one for the simulator |
| `core/` | Small tools that know nothing of the hardware: packet readers and writers, and callbacks |
| `chip/` | Drivers for the CH32V305, its start-up code and linker scripts |
| `board/` | The pin map, what the probe drives when, and its USB identity |
| `debug/` | SWD, JTAG, the debug session, trace capture, and the commands of CMSIS-DAP and of dseg's own protocol |
| `usb/` | Descriptors, one class for each interface, and the boundary with TinyUSB. What both images need is in `stack.*`, `device_description.hpp` and `descriptor_writer.hpp` |
| `app/` | `main` and the loop that ties it together |
| `boot/` | The bootloader, a program of its own. It uses `platform/`, `core/`, `chip/`, `board/`, and the shared part of `usb/` |

## How it stays up

- **One loop, no threads.** `Application::run` does one thing after another. Only three kinds of interrupt run in
  between, and none of them interrupts another: the USB controller's, which queues events for the loop; those of the DMA
  channels that receive trace and serial data, which count how often they have filled their ring, so that a lost byte is
  noticed; and a timer's, which checks the target's power. The few things that they share with the loop are changed
  under an `InterruptLock`.
- **Nothing waits for the host or the target.** Trace and serial data that nobody reads is dropped, and the trace
  status says so. Data to the target leaves by DMA.
- **One session at a time** has the cable to the target, whichever interface it came in by. See
  [below](#what-a-host-should-know).
- **A watchdog** that nothing can turn off resets a stuck probe after about two seconds. Code that may take longer than
  a pass of the loop feeds it at each step of real progress, such as one SWD access, and never from inside a wait
  for hardware.
- **Every wait ends**: for the crystal, for SPI, for a target that keeps answering WAIT.
- **A fault is remembered.** An exception, a failed bounds check or an unexpected interrupt is written to the backup
  registers, and the probe restarts. The host reads what happened with the vendor command `0x84`.
- **The target is let go**, its debug lines and nRESET, when a session ends, however it ends, and when nobody can use it
  any more: USB is unplugged or reset, or the computer goes to sleep. The blue LED goes out and a trace capture ends,
  too.
- **The target's power is watched.** The probe's 3.3 V only goes on while the target's supply pin is dead, and goes off
  within about 10 ms if the voltage leaves its range, whatever command the loop is busy with. It stays on when USB is
  reset or the computer sleeps, so that a target doesn't restart with the host.

## The bootloader

It runs at every reset, from the first 32 KiB of flash, and starts the application unless there is a reason to stay.
When it stays, the blue LED is on, and `dfu-util -l` shows the reason in the interface's name:

| Name | Why |
|---|---|
| `Application (update asked for)` | The application restarted into it, for `dfu-util` or vendor command `0x82`. Or the bootloader itself did, to take write protection off the application |
| `Application (BOOT held down)` | The button was down when the probe was plugged in |
| `Application (there is none)` | Flash is empty at `0x8000`, or holds something else |
| `Application (damaged)` | The application doesn't match the length and checksum noted when it was written |
| `Application (keeps failing)` | It went down three times in a row, each time within 10 seconds of starting. An application that hangs counts too, because the watchdog runs when it starts. Replugging the probe gives it another chance |

- **Only a whole application goes in.** The linker puts the image's length near its beginning. The bootloader refuses a
  file that doesn't begin like an application, or says that it is too long, before it touches the old one. That a file
  stops early or goes on after its end shows only when it has arrived. The old application is gone by then, and the
  bootloader waits for the right file.
- **Pulling the plug never leaves half an application running.** Its first page is written last, so what is there either
  is complete or doesn't start. After an update the bootloader notes the length and a checksum in the last 256 bytes
  of flash, and it compares them before each start.
- **It restarts into the new application** two seconds after an update. `dfu-util -d ,1209:0002 -e` sends it back to the
  one that is there, without an update.
- **It write-protects itself** in the chip's option bytes, at the end of the first update. The flash driver has no way to
  name its addresses either. That is against mistakes: the chip lets any application rewrite the option bytes, so one
  that means harm can take the protection off. If an application has protected its own sectors, the bootloader undoes
  that before an update.
- **Don't pull the plug during the first update.** If the power fails just as the option bytes are rewritten, the chip
  is read-protected from then on. The probe should still work and take updates, and the next one protects the bootloader.
  But a debugger on the test pads has to erase the whole chip to get in again. The same goes for the rare start at which
  the bootloader takes an application's protection off.

Two things to know when you write flash through the test pads:

- **The application, after an update over USB:** the note about the old one stays behind, so the bootloader calls the
  new one damaged. Load it once more over USB, or erase the chip first and write both images.
- **The bootloader, once it is write-protected:** `wlink flash` lifts the protection by itself. On a Raspberry Pi,
  `./flash.sh -w +ff00 0x1ffff808 -b` in [`pi-funprog`](../pi-funprog/) should; that comes from reading `minichlink`'s
  source and hasn't been tried. The next update over USB puts the protection back.

## The simulator

The tests don't replace the drivers with fakes. They run the real ones on `ProbeModel` (`tests/simulator`), a model
of the chip's registers and the board's nets, down to the levels on the debug cable, each bit on the serial lines and
the voltages at the ADC. The application's tests run the real TinyUSB, too, on a model of the USB controller, with
`UsbHost` as the computer at the other end of the cable. It enumerates the probe, resets the bus, sleeps, and unplugs
it. In the bootloader's tests, a simulated computer calls the bootloader in TinyUSB's place. The model fails a test when
the firmware does something the hardware would not forgive:

- uses a peripheral whose clock is off, or a register the model doesn't know
- drives a net that a translator, another pin or the target is driving
- runs an SPI with interrupts on or faster than its pins allow, or lets its receive buffer overrun
- changes a DMA channel while it runs, or reads the ADC before it is ready
- gives a USB endpoint two transfers at once, or one while it is closed, or fails one of TinyUSB's own checks
- leaves the watchdog hungry
- changes flash out of order, without erasing it first, at too high a clock, or while reading from it, or reads the
  chip's unique number at full speed

How fast everything runs follows from the registers that the firmware writes, not from what the firmware takes its clocks
to be: a wrong setting of the PLL or of the USB PHY gives a serial port at a wrong rate, or a probe that doesn't
connect. The target's answers arrive after a round trip that a test can set, and an SPI that samples them too early or
too late reads noise. The start-up code can't run on a PC, so the build checks the vector table of each image instead
(`cmake/check-image.cmake`).

A model is only as right as our reading of the datasheet, so passing says nothing about analog behaviour or about
mistakes in that reading. [`docs/probe-hs-bring-up.md`](../../docs/probe-hs-bring-up.md) is for those.

| Tests | What they do |
|---|---|
| `tests/unit` | One class at a time, the whole firmware from its USB side, what Windows, a terminal and `dfu-util` ask it, and 20,000 random packets, with the address and undefined-behaviour sanitizers on |
| `tests/boot` | The bootloader through resets, updates from a simulated USB host, and a power cut at every flash operation of an update |
| `tests/end-to-end` | [`dseg-core`](../../crates/dseg-core) attaches to simulated chips through this firmware, reads and writes their memory at every clock, and programs flash, with CMSIS-DAP and with dseg's own protocol. Over JTAG it scans chains and debugs a RISC-V chip |

## What a host should know

- **Two programs** may use the probe at once, one through CMSIS-DAP and one through dseg's own protocol, but only the
  one that connected last has a session. The other's next access fails, and nothing that it does disturbs the new
  session. Each has its own clock and settings.
- **What a program leaves behind** stays: an answer that it hasn't read, half a frame, the last trace data. The next
  program gets it first, because nothing tells the probe that somebody else is there now. A program that wants a clean
  start clears the halt of its endpoints or selects setting 0 of its interface, and the probe drops all that. The
  exceptions are text on its way to the target, and trace that is captured afterwards because the last program's capture
  still runs.
- **Trace and serial data wait while the probe works on a request**, in buffers of 8 and 4 KiB. While a debugger sends
  one longest request after another at the default clock, trace at 2.7 Mbit/s and text at 1.8 Mbit/s come through
  whole. A slower clock or a target that keeps the probe waiting can cost some. The trace status then says so. For the
  serial port nothing does: its USB class could tell, but terminals don't show it.
- **The serial port refuses** a rate or a format that it can't make: 5, 6 or 7 data bits, one and a half stop bits, or a
  parity bit that never changes. It goes on with the last one. Linux doesn't tell the program that asked.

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
- nRESET is let go when a session ends and when USB is unplugged or reset, not only the debug lines. The Rust version
  keeps holding it.
- The target is let go when the computer sleeps, too.
- The target's power is checked during a long command, not only between two of them, and it only counts as on once the
  voltage has settled.
- The vendor command `0x80` takes 0 and 1 and answers anything else with an error. The Rust version switches the power
  on for any number but 0.
- `DAP_SWJ_Pins` answers as soon as the pins that it waits for have the levels asked for.
- An SPI that stops answering costs one access instead of hanging the probe.
- `DAP_WriteABORT` over JTAG uses the debug port's ABORT instruction. The Rust version writes to address 0 of DPACC,
  where a JTAG debug port has nothing, so the abort never arrives.
- `DAP_JTAG_IDCODE` finds a device behind others that have an IDCODE. The Rust version takes each of them for one bit
  instead of 32.
- Single bits, in SWD and JTAG, wait at least 62 ns for the target's answer at any clock. Whole bytes come through the
  SPI, which can't wait, so a cable or a target that is slower than that still needs a slower clock.
- A JTAG debug port with an instruction register of 8 bits works, as newer ones have it. The Rust version sends it zeros
  where the ones have to be.
- A read that waits for a value and never sees it answers `0x11`, as the standard has it: the access was OK and the
  value was wrong. The Rust version answers `0x10`.
- A clock of 0 Hz is refused in `DAP_SWJ_Clock`.
- An instruction register over 64 bits long is refused in `DAP_JTAG_Configure`.
- `DAP_SWO_ExtendedStatus` answers with the parts that the host asks for, as Arm's firmware does. The Rust version
  always sends 14 bytes.
- `DAP_SWO_Mode` stops a running capture unless it asks for the encoding in use.
- Trace that has been captured when the host stops the capture still goes out on the endpoint. The Rust version keeps
  it back.
- A trace rate below 1,099 bit/s and a serial port rate below 550 bit/s are refused: the dividers have 16 bits. The Rust
  version accepts lower ones and runs at some other rate.
- The serial port sends by DMA, and it notices when more has arrived than its buffer holds. It then drops what is there,
  and what follows is whole. In the Rust version old and new bytes mix.
- The serial port's rate changes only after the last byte that the host sent before has left. In the Rust version, a
  packet that was still waiting goes out at the new rate.
- The serial port can add a parity bit and a second stop bit, and refuses what it can't do. The Rust version takes any
  format and rate, reports it back, and runs without parity at some rate that it can make.
- JTAG ends at 18 MHz. The Rust version goes up to 36 MHz, where it takes a fast target and a short cable to read the
  answers right.
- The vendor command `0x83`, which has SWD read its answers later, says so when it can't: without an SWD session, and
  at any clock but 36 MHz. The Rust version always answers OK.
- The serial port ends at 2.25 Mbit/s, where the Rust version goes up to 9 Mbit/s. It shares its bus clock with JTAG,
  which needs a slow one to read late answers safely on every lot of the chip.
- CMSIS-DAP and dseg's own protocol have a session each, and the last one to connect gets the cable. In the Rust version
  they share one, so two programs change each other's clock and wire without noticing.
- An endpoint that the host starts over forgets what was waiting in it, and works again after a halt.
- The probe asks its USB port for 500 mA, because a target that it powers may take 300 mA. The Rust version asks for
  100 mA.
- A frame of dseg's own protocol that is too long or ends early is answered with an error. The Rust version drops the
  one and waits for the rest of the other.
- Voltage readings are corrected by the ADC's calibration, which the chip measures but doesn't apply.
- The bootloader checks the whole application before each start, not only its first words, and gives up on one that
  keeps failing.
- The bootloader restarts the probe after an update. The Rust one waits to be replugged.
- The application may be 256 bytes shorter, 98,048 in all, because the last page of flash is the bootloader's.
