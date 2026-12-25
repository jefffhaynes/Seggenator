# probe-hs firmware

The firmware of [probe-hs](../../hardware/probe-hs/): the application, which is the debug probe, and a bootloader that
updates it over USB. Both are in C++, and [STYLE.md](STYLE.md) is how the code is written. **Neither has run on
hardware:** the first boards haven't arrived. [`docs/probe-hs-bring-up.md`](../../docs/probe-hs-bring-up.md) is the
checklist for them.

| What it does | |
|---|---|
| SWD and JTAG | SWD up to 36 MHz and JTAG up to 18 MHz, down to 1 kHz |
| CMSIS-DAP v2 | every command but Manchester trace, over high-speed USB |
| dseg's own protocol | everything that [`dseg-proto`](../../crates/dseg-proto) defines |
| Trace (SWO) | up to 4.5 Mbit/s with UART encoding, through commands or on an endpoint of its own |
| Serial port to the target | 550 bit/s to 2.25 Mbit/s; 8 data bits, odd, even or no parity, one or two stop bits |
| Target power | 3.3 V on request, and voltage readings |
| Updates | over USB, with standard DFU |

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

[`pi-funprog`](../pi-funprog/) programs a new board from a Raspberry Pi, and `wlink` does with a WCH-LinkE.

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

## Adding a part

1. Add the registers it uses to the simulator first, as strict as the datasheet.
2. Write the driver in `chip/`, then the feature in the directory it belongs to, as a class that holds its hardware.
3. If it takes the target's lines, make it a member of `Session`'s variant, so that it can't run beside another.
4. If it has a USB interface, add it to `descriptors.cpp`; the build fails if the lengths don't add up.
5. List the source files in `CMakeLists.txt`. Test each class, then the whole path end to end.

## What a host should know

The application is one USB device with four functions: CMSIS-DAP v2, dseg's own protocol, a serial port and DFU.
No system needs a driver for them. On Linux, dseg's [udev rules](../../packaging/linux/60-dseg.rules) let people use the
probe without root.

Beside the standard's commands, CMSIS-DAP has five of the probe's own. Their numbers are in the range that the standard
leaves to vendors:

| Command | What it does | Described in |
|---|---|---|
| `0x80` | switches the target's 3.3 V on or off | `debug/supply_commands.hpp` |
| `0x81` | reads the voltages of the target's supply and nRESET | `debug/supply_commands.hpp` |
| `0x82` | restarts into the bootloader | `debug/dap.hpp` |
| `0x83` | picks SWD's sampling point at 36 MHz | `debug/swd.hpp` |
| `0x84` | says why the probe last restarted | `chip/fault_log.hpp` |

- **The blue LED** is on while the host says that it is connected (`DAP_HostStatus`). A probe without a debugger shows
  no light. The green one is on while the target's 3.3 V is switched on.
- **Two programs** may use the probe at once, one through CMSIS-DAP and one through dseg's own protocol, but only the
  one that connected last has a session. The other's next access fails, and nothing that it does disturbs the new
  session. Each has its own clock and settings.
- **What a program leaves behind** stays: an answer that it hasn't read, half a frame, the last trace data. The next
  program gets it first, because nothing tells the probe that somebody else is there now. A program that wants a clean
  start clears the halt of its endpoints or selects setting 0 of its interface, and the probe drops all that. The
  exceptions are text on its way to the target, and trace that is captured afterwards because the last program's capture
  still runs.
- **When the computer sleeps or USB is unplugged**, the probe lets go of the target, nRESET included, and the blue LED
  goes out. A debugger has to connect again afterwards. The target's power stays as it is.
- **Four requests may be on their way** before the host reads the first answer. On a full-speed port, such as one behind
  an old hub, packets are 64 bytes instead of 512, and `DAP_Info` says so.
- **Retries have a time limit, too.** Repeating an access that is answered WAIT, or a read that waits for a value, stops
  after half a second, however many tries the host allows.
- **An SPI that stops answering** costs one access. The next one starts it again.
- **`DAP_ExecuteCommands` inside another** is refused, as following them could overflow the stack.
- **`DAP_JTAG_Configure`** takes up to 8 devices, with instruction registers of up to 64 bits.
- **The sampling point** that `0x83` picks lasts until the next clock is set or the next session begins. Without an SWD
  session, or at any clock but 36 MHz, the late one is refused.
- **`0x80` takes 0 or 1** and refuses anything else. It also refuses to switch the power on while the target has power
  of its own.
- **`DAP_SWO_Mode`** stops a running capture unless it asks for the encoding in use. What has been captured when a capture
  stops still goes out.
- **Trace and serial data wait while the probe works on a request**, in buffers of 8 and 4 KiB. While a debugger sends
  one longest request after another at the default clock, trace at 2.7 Mbit/s and text at 1.8 Mbit/s come through
  whole. A slower clock or a target that keeps the probe waiting can cost some. The trace status then says so. For the
  serial port nothing does: its USB class could tell, but terminals don't show it.
- **The serial port sends on the target's TDI.** It can do that only during an SWD session; it receives at any time. What
  the host sends at other times is dropped, and so is what the target sent if nobody reads it before the buffer is full.
  A text goes out at the rate that was set when the host sent it.
- **The serial port refuses** a rate or a format that it can't make: 5, 6 or 7 data bits, one and a half stop bits, or a
  parity bit that never changes. It goes on with the last one. Linux doesn't tell the program that asked.
- **The serial port ends at 2.25 Mbit/s.** It shares its bus clock with JTAG, which needs a slow one to read late answers
  safely on every lot of the chip.
- **A frame of dseg's own protocol** that is too long or ends early is answered with an error.
