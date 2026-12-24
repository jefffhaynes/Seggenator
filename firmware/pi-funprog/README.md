# pi-funprog: first programming of probe-hs from a Raspberry Pi

probe-hs's CH32V305 has no reachable ROM bootloader (the QFN-28 ties BOOT0 low inside), so the first image has to go
in through the debug pads, TP1 (SWDIO) and TP2 (SWCLK). WCH's debug protocol on those pads is its own two-wire
RVSWD, not ARM SWD, so a CMSIS-DAP or J-Link probe can't do it. The usual tool is a WCH-LinkE; this directory does
the same job with a Raspberry Pi's GPIO pins instead.

It reuses [ch32fun](https://github.com/cnlohr/ch32fun)'s `minichlink` programmer and its "funprog" programmer core,
the code behind the [ESP32](https://github.com/monte-monte/funprog_esp32) and
[Arduino](https://github.com/monte-monte/funprog_atmega) programmers (the Arduino one lists the CH32V305 as tested).
`pi-funprog` runs that core as a Linux process that bit-bangs RVSWD on two GPIO lines, and offers `minichlink` a
pseudo-terminal where it would normally open the programmer's USB serial port.

**Status:** builds for 64-bit and 32-bit Raspberry Pi OS, and passes an end-to-end test against a simulated target
(`make test`). It has not yet programmed a real chip. [`docs/probe-hs-bring-up.md`](../../docs/probe-hs-bring-up.md)
has the order to bring up a new board in, starting with this.

## Wiring

| probe-hs pad | Signal | Raspberry Pi header |
|---|---|---|
| TP1 | SWDIO (PA13) | pin 18 (GPIO24) |
| TP2 | SWCLK (PA14) | pin 16 (GPIO23) |
| TP5 | GND | pin 20 (GND) |
| TP4 | +3.3 V | leave unconnected |
| TP3 | NRST | leave unconnected |

- Power the probe from its own USB-C port, best plugged into the Pi, so the grounds are already shared. Don't feed
  3.3 V into TP4: that back-feeds the AMS1117's output.
- The pads are test points, not a header: solder short wires to them, or hold pogo pins on them. Keep the wires under
  about 20 cm.
- `pi-funprog` turns on the Pi's internal pull-up on SWDIO. A 330 Ω to 1 kΩ resistor in series with SWDIO is optional
  insurance: a Pi can't hand the line to the target as quickly as a microcontroller can, so for a few microseconds at
  the start of each read both sides may drive it.
- `pi-funprog` only drives the pins while `minichlink` is connected.
- Other pins: `PI_FUNPROG_ARGS="--swdio N --swclk M"` (BCM GPIO numbers).

## Build (on the Pi)

```sh
sudo apt install build-essential git libusb-1.0-0-dev libudev-dev
sudo apt install cmake ninja-build    # only to build the firmware images here, too
cd firmware/pi-funprog
make
```

`make` fetches ch32fun at the commit this was tested with (a shallow, sparse clone into `ch32fun/`), applies
[`minichlink-pty.patch`](minichlink-pty.patch), and builds `pi-funprog` and `minichlink` here. Both are built from
ch32fun's code, under its MIT license, which `make` copies here as `LICENSE-ch32fun`: pass it on with any copy of
either program. The patch is four lines:
`minichlink` pulses DTR to reset Arduino-style programmers, and a pseudo-terminal has no DTR line, so the patched
`minichlink` skips that step instead of giving up. Use the `minichlink` built here, not a system one.

The GPIO devices are open to the `gpio` group, which the default Raspberry Pi OS user is in.

## Firmware images

`minichlink` writes raw binaries. `make images` builds the [firmware](../probe/) and puts `probe-hs-boot.bin` and
`probe-hs.bin` here. It needs CMake 3.25 and Ninja, and downloads the RISC-V compiler the first time. It works on any
Linux or macOS machine, after which you copy the two files over, or on the Pi itself with the 64-bit Raspberry Pi OS.

## Program the probe

```sh
./flash.sh -w probe-hs-boot.bin 0x08000000 -w probe-hs.bin 0x08008000 -b
```

`flash.sh` starts `pi-funprog`, runs `minichlink -C funprog -c s:<its pseudo-terminal>` with your arguments, and
stops `pi-funprog` afterwards. This writes the bootloader at the start of flash and the application at 32 KiB
(`kApplicationStart` in `probe/src/chip/handoff.hpp`), then lets the chip run: the bootloader finds the application and starts
it, and the probe should enumerate as `1209:0001` "probe-hs CMSIS-DAP" (`lsusb`). From then on the application can be
updated over USB with `dfu-util`, without the Pi.

**This is for a new board.** After the first update over USB, the same command no longer works: the bootloader has
write-protected itself, and it takes an application that didn't come over USB for a damaged one. The
[firmware README](../probe/README.md#the-bootloader) says what to do then.

To check what's in flash afterwards:

```sh
./flash.sh -r readback.bin 0x08000000 $(stat -c %s probe-hs-boot.bin) && cmp readback.bin probe-hs-boot.bin
./flash.sh -i      # chip type, flash size, read protection
```

Speed isn't measured yet. Each GPIO operation is a system call of a microsecond or two, which puts the debug clock
somewhere around 100 kHz; both images together (about 63 KiB) should take well under a minute.

### If it doesn't connect

- `Failed to DTR reset`: that `minichlink` isn't the patched one; use `./flash.sh` or `./minichlink` from here.
- No chip found: check TP5 ground and that the probe is powered; then try a slower clock with
  `PI_FUNPROG_ARGS="--half-period-ns 5000"`.
- `cannot open /dev/gpiochip0: Permission denied`: add your user to the `gpio` group and log in again.
- `cannot claim GPIO line`: something else holds that pin; pick others with `--swdio`/`--swclk`.
- Read protection enabled (`-i` reports it): `./flash.sh -p` removes it, which erases the flash, bootloader included.
  Write both images again afterwards.
- `pi-funprog` on its own (`./pi-funprog --help`) prints its pseudo-terminal and stays up for repeated `minichlink`
  runs.

## How it works

| File | What it does |
|---|---|
| `pi_funprog.c` | Opens the pseudo-terminal, greets `minichlink` the way the other funprog programmers do (`!` and a type byte), then passes each length-prefixed request to ch32fun's `HandleCommandBuffer` |
| `bitbang_rvswdio.h` | RVSWD frames on two lines: the platform half that ch32fun's `funprog_rvswdio.h` expects |
| `gpio_chardev.c` | The lines themselves, through the Linux GPIO character device (`/dev/gpiochipN`, uAPI v2); finds the Pi's 40-pin header controller on a Pi 1 to 5 |
| `funprog_config.h`, `funprog_port.h` | Build options and platform hooks for the funprog core |
| `minichlink-pty.patch` | Lets `minichlink` open a port with no DTR line |
| `flash.sh` | One command: start `pi-funprog`, run `minichlink`, stop `pi-funprog` |
| `test/` | `sim_pins.c` replaces the GPIO lines with a simulated CH32V305 debug port; `run.sh` drives it with `minichlink` |

Two things differ from the microcontroller ports:

- **SWDIO changes only while SWCLK is low.** The microcontroller ports release SWDIO while SWCLK is still high, tens of
  nanoseconds before pulling SWCLK low. A GPIO call here takes a microsecond or more, and the target pulls SWDIO up,
  so released that early the line would rise while SWCLK is high, which the target reads as a STOP in the middle
  of a frame. The simulated target checks for exactly this.
- **RVSWD only.** The single-wire SWIO protocol of the CH32V003 encodes bits as pulse widths of a few hundred
  nanoseconds, which a Linux process can't produce reliably. The CH32V20x/V30x family uses RVSWD.

`make test` needs no hardware. One `pi-funprog` process, built against the simulator, serves two `minichlink` runs
that each identify the chip as a CH32V305 and write and read back a debug register. The simulated target checks
every frame: 53 clocks between START and STOP, even parity on the header and on write data, no host change of SWDIO
while SWCLK is high, no host drive on a clock edge where the target drives, and host sampling only while SWCLK is low.
A version that releases SWDIO while SWCLK is high, as the microcontroller ports do, fails it.

The simulator doesn't model the flash controller, so programming itself (erase, page writes) is exercised only on a
real chip; that part is ch32fun's code, which the Arduino and ESP32 programmers already use on the CH32V305.
