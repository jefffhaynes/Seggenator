# probe-hs Rev A bring-up

A checklist for the first probe-hs boards: from a bare board to debugging an STM32N6570-DK through it. Each step
says what should happen and what a failure points at, and later steps rely on the earlier ones, so work down the list
and stop at the first step that fails. The firmware is in [`firmware/`](../firmware/); none of it has run on a board
before this checklist, so expect to find bugs, and note what each board did in the [record](#record-for-each-board)
at the end.

## What you need

- A Rev A board and a USB-C data cable.
- For first programming, one of:
  - a Raspberry Pi with the 40-pin header (any model from the Pi 1 to the Pi 5) running Raspberry Pi OS, three
    jumper wires and a way to touch the test pads (short soldered wires, or pogo pins), or
  - a WCH-LinkE in its RISC-V mode, with [`wlink`](https://github.com/ch32-rs/wlink).
- A multimeter, and ideally an inline USB-C power meter.
- The STM32N6570-DK, and a cable to its MIPI20 debug connector CN10 (see [step 6](#6-first-debug-of-the-n6-dk)).
- On the PC: this repository built (`cargo build --release` at the root), and CMake 3.25 and Ninja for the firmware.

There are two firmware images, both raw binaries: the bootloader, `probe-hs-boot.bin`, and the application,
`probe-hs.bin`. On Linux or macOS, `make images` in [`firmware/pi-funprog`](../firmware/pi-funprog/) builds both and
puts them there. On Windows, or without `make`, the commands are in
[`firmware/probe`](../firmware/probe/README.md#build-and-test). Every CI run keeps the images it built, too, as the
artifact `probe-hs-firmware`.

Tools used below, all in this repository:

| Tool | What it does here |
|---|---|
| [`firmware/pi-funprog`](../firmware/pi-funprog/) (`flash.sh`) | Programs the board through its test pads from a Raspberry Pi |
| `cargo run -p dseg-core --example probe-hs-check` | Talks to the probe's CMSIS-DAP interface directly: identity, voltages, target power, the status LED, and a raw `DPIDR` read. Nothing else in the stack is involved, so a failure here is the probe's |
| `dseg` (`cargo run -p dseg-cli --`) | The debug tools: `list`, `call`, `rtt`, `gdb` |
| [`bench/stm32n6/bench.ps1`](../bench/stm32n6/bench.ps1) | The STM32N6570-DK bench, which runs with any probe named by `-Probe` |

Below, `probe-hs-check` is short for `cargo run -p dseg-core --example probe-hs-check --`, and `dseg` for
`cargo run --release -p dseg-cli --` (or the built `target/release/dseg`).

## 1. Before power

- [ ] **Look at the board.** U1 (the CH32V305 QFN-28) is the right way round with no bridges between its pins; the
  12 MHz crystal Y1 sits on its pads (its footprint was fixed before ordering); D1 (blue) and D2 (green) face as the
  silkscreen shows; the USB-C receptacle's pins are soldered and not bridged.
- [ ] **The 20-pin header.** J3 is through-hole, and the cheapest JLCPCB order leaves it off for hand-soldering. Fit
  it if it's missing; everything up to step 6 works with the 10-pin J2 alone.
- [ ] **No shorts.** With the meter on resistance, unpowered: VBUS to GND, +3V3 (TP4) to GND, and VTREF (J2 pin 1)
  to GND. None should read near 0 Ω. VTREF sits on a 100 kΩ + 100 kΩ divider, so expect hundreds of kΩ there.

## 2. First power, no firmware

Plug the probe into a USB port, through the power meter if you have one. With nothing on the target headers:

- [ ] **Current** is a few tens of mA at most and nothing gets warm. Unplug at once if it's over about 150 mA.
- [ ] **+3V3** at TP4 is 3.25 to 3.35 V (AMS1117-3.3).
- [ ] **VTREF** at J2 pin 1 is 0 V: target power is off (R21 holds `TPWR_EN` low).
- [ ] **LEDs** are both off (a faint glow on D1 is fine: PC12 floats until firmware runs).
- [ ] **No USB device appears.** A blank MCU doesn't start its USB controller.

## 3. First programming

The CH32V305 in this package has no ROM bootloader on a pin, so the first images go in through the test pads with
WCH's own two-wire debug protocol (RVSWD): TP1 SWDIO (PA13), TP2 SWCLK (PA14), TP3 NRST, TP4 +3.3 V, TP5 GND. Load
the bootloader on its own first: if it runs, the crystal, the clocks, the USB high-speed PHY and the flash all work,
before the much larger application is involved.

### With a Raspberry Pi

[`firmware/pi-funprog/README.md`](../firmware/pi-funprog/README.md) has the details. In short:

| probe-hs pad | Signal | Raspberry Pi header |
|---|---|---|
| TP1 | SWDIO | pin 18 (GPIO24) |
| TP2 | SWCLK | pin 16 (GPIO23) |
| TP5 | GND | pin 20 (GND) |
| TP4 | +3.3 V | leave unconnected |
| TP3 | NRST | leave unconnected |

Power the probe from its own USB-C port, plugged into the Pi, so the two share a ground and the Pi can see it on USB.
Don't feed 3.3 V into TP4: it would back-feed the regulator. On the Pi:

```sh
sudo apt install build-essential git libusb-1.0-0-dev libudev-dev dfu-util
sudo apt install cmake ninja-build    # only to build the firmware images on the Pi, too
cd firmware/pi-funprog
make                      # pi-funprog and the patched minichlink
make test                 # optional: the end-to-end test against a simulated chip, no board needed
```

and copy `probe-hs-boot.bin` and `probe-hs.bin` into `firmware/pi-funprog/`.

- [ ] **The chip answers.** `./flash.sh -i` reports a CH32V30x, its flash size and whether read protection is on. If
  it finds no chip: check TP5 and that the probe is powered, then try a slower clock with
  `PI_FUNPROG_ARGS="--half-period-ns 5000" ./flash.sh -i`. If read protection is on, `./flash.sh -p` removes it and
  erases the flash.
- [ ] **The bootloader goes on and reads back.**

  ```sh
  ./flash.sh -w probe-hs-boot.bin 0x08000000 -b
  ./flash.sh -r readback.bin 0x08000000 $(stat -c %s probe-hs-boot.bin) && cmp readback.bin probe-hs-boot.bin
  ```

  The `-b` lets the chip run afterwards. Note how long the write took: the Pi's speed hasn't been measured yet.

### With a WCH-LinkE instead

Wire its SWDIO to TP1, SWCLK to TP2 and GND to TP5, leave its 3.3 V pin unconnected, and power the probe from USB.
Then:

```sh
wlink flash --address 0x08000000 probe-hs-boot.bin
```

### The bootloader runs

With only the bootloader in flash, it finds no application and stays in USB DFU mode:

- [ ] **D1, the blue LED, is on steadily.**
- [ ] **It enumerates as `1209:0002` "probe-hs bootloader"**, at high speed. On Linux, `lsusb -d 1209:0002` lists it
  and `lsusb -t` shows its port at `480M`. On Windows, Device Manager lists it under "Universal Serial Bus devices"
  with no warning mark, with no driver installed by hand.
- [ ] **It says why it waits.** `dfu-util -l` lists one DFU interface, named "Application (there is none)". The
  [other names](../firmware/probe/README.md#the-bootloader) are worth knowing for later.
- If D1 is on but nothing enumerates, suspect USB: the D+/D- routing, the ESD array U2, or the 12 MHz crystal (the
  USB PHY's PLL needs it). If D1 stays off too, the bootloader isn't running: read the flash back and compare.

### The application goes on

Through the bootloader, which tests it too. From the Pi, with the probe plugged into it:

```sh
sudo dfu-util -d 1209:0002 -D probe-hs.bin
```

- [ ] **dfu-util finishes without errors**, and two seconds later the probe restarts into the application by itself:
  D1 goes out and `1209:0002` leaves USB.
- If the bootloader comes back instead, `dfu-util -l` says why. "Application (keeps failing)" means that the
  application went down three times in a row, each time within 10 seconds of starting. On Linux, `dmesg -w` shows each
  time that it came up on USB. Load a fixed image with the same command. To try the same one again, unplug the probe
  and plug it back in; with **BOOT held** while you do, the bootloader stays whatever the application is like.

- [ ] **First board only: a second update works, too.** Run `probe-hs-check bootloader` and the same `dfu-util` command
  again. At the end of the first update the bootloader write-protects itself, which rewrites the chip's option bytes.
  The second one shows that the application's part of flash stayed writable. Do this while the test pads are still
  within reach: if the update fails, they are the only way back. The
  [firmware README](../firmware/probe/README.md#the-bootloader) says how to write both images again.

If the DFU download fails, put the application on through the pads instead, and come back to DFU later:
`./flash.sh -w probe-hs.bin 0x08008000 -b`, or `wlink flash --address 0x08008000 probe-hs.bin`. That works as long as
no update has gone through over USB (see [Known gaps](#known-gaps)).

- [ ] **First board only, and last on it: updates work with read protection on.** If the power fails just as the
  bootloader protects itself, the chip can end up read-protected. The manual says that the bootloader still gets to
  write flash then, and nobody has tried. Come back to this when all the other checks are done: set the protection with
  `./flash.sh -P` or `wlink protect`, unplug the probe, plug it back in, and update it over USB once more. Taking the
  protection off, with `./flash.sh -p` or `wlink unprotect`, erases the whole chip, so write both images again.

## 4. USB enumeration and the LEDs

The bootloader checks the application at every reset and starts it if it is whole.

- [ ] **It enumerates as `1209:0001` "probe-hs CMSIS-DAP"**, manufacturer "dseg", at high speed, with a serial
  number of 24 hex digits (the chip's unique ID). Write the serial number in the record. It is a composite device
  with four functions:

  | Function | On Windows | On Linux |
  |---|---|---|
  | "CMSIS-DAP v2 Interface" | WinUSB, bound by itself (Microsoft OS 2.0 descriptors) | vendor interface, through libusb or nusb |
  | "probe-hs native" | WinUSB, bound by itself | vendor interface |
  | VCOM (CDC-ACM) | a COM port ("USB Serial Device") | `/dev/ttyACM*` |
  | DFU runtime | WinUSB, bound by itself | used by `dfu-util -e` |

- [ ] **D1 is off.** The application lights it only while a debugger holds a session; USB enumeration is the sign
  that it runs. D2 is off: target power is off.
- [ ] **Our tools see it.** `dseg list --probes` shows it among the debug probes, and `dseg call probe.list` lists it as
  `probe:hs-<serial>` with kind `cmsis-dap`.
- [ ] **Windows only: no driver to install.** Use a PC that has never had a driver assigned to the probe by hand. Device
  Manager shows none of the four functions with a warning mark. Then, with no other program using the probe,
  `dfu-util -d 1209:0001,1209:0002 -D probe-hs.bin` restarts it into the bootloader and loads the image. The first time,
  Windows may take longer to set the bootloader up than the 5 seconds dfu-util waits ("Lost device after RESET?"): run
  the same command again. The probe restarts into the new image by itself.
- [ ] **Linux only: access without sudo.** dseg's udev rules (`packaging/linux/60-dseg.rules`, which the .deb, .rpm and
  `install.sh` install) cover both the application and the bootloader. On a machine without dseg installed, such as
  the Pi, this one does the same for the logged-in user:

  ```sh
  echo 'SUBSYSTEM=="usb", ATTR{idVendor}=="1209", ATTR{idProduct}=="000[12]", MODE="0660", TAG+="uaccess"' \
    | sudo tee /etc/udev/rules.d/70-probe-hs.rules
  sudo udevadm control --reload-rules && sudo udevadm trigger
  ```

  then unplug and replug the probe.

## 5. CMSIS-DAP checks, power and LEDs

Nothing on the target headers yet.

- [ ] **Identity.** `probe-hs-check` with no arguments prints what `DAP_Info` reports and the voltages:

  | Line | Expected |
  |---|---|
  | vendor, product | dseg, probe-hs CMSIS-DAP |
  | serial | the 24 hex digits from step 4 |
  | CMSIS-DAP, firmware | 2.1.1, 0.1.0 |
  | can do | SWD, JTAG, SWO UART, atomic commands, SWO streaming |
  | packets | 512 bytes, 4 buffered |
  | SWO buffer | 8192 bytes |
  | VTREF, nRESET | 0.00 V or close to it, with nothing attached |

  VTREF and nRESET are measured against the MCU's internal reference, which is only accurate to a few percent;
  compare them with the meter once and note the error.
- [ ] **The status LED.** `probe-hs-check led on` lights D1 and `probe-hs-check led off` puts it out.
- [ ] **Target power.** `probe-hs-check power on` answers "target power on" with VTREF about 3.2 to 3.3 V, D2 (green)
  lights, and the meter reads the same at J2 pin 1 and J3 pin 1. `probe-hs-check power off` puts D2 out and VTREF falls
  back to 0 V. On Rev A, do every target-power check with nothing on the target headers but what the step names: its
  interlock doesn't work (see [Known gaps](#known-gaps)).
- [ ] **Power under load (optional).** With a 33 Ω resistor from VTREF to GND (about 100 mA), power on: VTREF should
  stay above 3.0 V. Below that the firmware turns power off again by itself within about 10 ms.
- [ ] **Power is refused on a powered target.** With a target that has its own supply attached (the N6 DK in the next
  step does), `probe-hs-check power on` answers "target power refused" and D2 stays off.
- [ ] **The bootloader on request.** `probe-hs-check bootloader` restarts the probe into DFU mode (D1 on, "probe-hs
  bootloader" enumerates, and `dfu-util -l` shows "Application (update asked for)"). Unplug and replug to return to the
  application.

## 6. First debug of the N6 DK

### Setting up

- [ ] **The DK in development boot.** BOOT1 to 1 and BOOT0 to 0 (switches SW1 and SW2), then power-cycle it. In
  development boot the boot ROM opens debug access and waits. A reset of the N6 (its reset button, or a tool's reset)
  closes debug access again until the board is power-cycled, so avoid resets throughout.
- [ ] **The DK powered, its ST-LINK idle.** Power it from its ST-LINK USB-C port, CN6, as usual (JP2 on 5V_STLK).
  Close STM32CubeIDE and STM32CubeProgrammer and anything else that might open the on-board ST-LINK, whose SWD
  lines are wired to the same pins. If the probe can't reach the N6 in the steps below but reads other targets,
  try powering the DK from USB1 (CN18) instead, with JP2 on USB_SNK and the ST-LINK port unplugged.
- [ ] **The cable.** CN10 on the DK is a MIPI20 (Arm 20-pin, 1.27 mm) debug and trace connector, whose pins 1 to
  10 carry the same signals as probe-hs's 10-pin J2: VTREF (the DK's 3.3 V VDDIO), SWDIO (PA13), SWCLK (PA14),
  SWO (PB5), TDI (PA15) and NRST. Either:
  - a 20-way 1.27 mm cable from the [target adapter](../hardware/target-adapter/)'s J4 (Arm Cortex 20-pin) to CN10,
    with a 20-way 2.54 mm ribbon from probe-hs's J3 to the adapter's J1, or
  - a 10-way 1.27 mm cable from J2 onto pins 1 to 10 of CN10, if CN10's body lets a 10-way plug seat there.

  Don't use the DK's Tag-Connect footprint CN1 with a standard 10-pin cable: its pin 9 is JNRST (PB4), which a
  Cortex 10-pin cable ties to ground.

  TDI (PA15) is also one of the DK's LCD signals, and probe-hs drives TDI during SWD sessions (it doubles as VCOM
  transmit). R13 (220 Ω) keeps any fight to about 15 mA; the bench firmware doesn't use the LCD.

### Checks

- [ ] **The probe sees the DK's supply.** `probe-hs-check` shows VTREF about 3.3 V and nRESET about 3.3 V (released).
  `probe-hs-check power on` is refused.
- [ ] **A raw `DPIDR` read.** `probe-hs-check dpidr` connects at 1000 kHz (the firmware rounds down to its nearest
  SPI clock, 562.5 kHz) and reads `DPIDR`. Expect an Arm debug port, "DPv2, designer Arm" (dseg-core's simulator models
  the N6's as `0x6ba02477`), with normal sampling, "not at this clock" for late sampling, and D1 lit during the read. If
  nothing answers, check the cable's orientation, VTREF, and that no other tool holds the ST-LINK.
- [ ] **The SWD clock ceiling.** Repeat with `probe-hs-check dpidr 4000`, `9000`, `18000` and `36000` (2.25, 9, 18
  and 36 MHz) and note in the record which of them read, at 36 MHz with either sampling point. The firmware uses late
  sampling there by itself. The target's answer comes back after a round trip through two translators and its own
  output delay, which should take 15 to 35 ns at 3.3 V, and longer at 1.2 to 1.8 V. What the datasheet leaves for it:

  | Clock | Sampling | Works if the round trip takes |
  |---|---|---|
  | 9 MHz | normal | up to 101 ns |
  | 18 MHz | normal | up to 46 ns: every 3.3 V target |
  | 36 MHz | normal | up to 18 ns: few |
  | 36 MHz | late | 10 to 32 ns: most 3.3 V targets |
- [ ] **A session through dseg.**

  ```sh
  dseg call probe.list
  dseg call session.open '{"probe": "probe:hs-<serial>", "speed_khz": 4000, "connect": "attach"}'
  dseg call chip.info
  dseg call core.halt
  dseg call core.registers '{"names": ["pc", "sp", "xpsr"]}'
  dseg call core.step '{"mode": "instruction"}'
  dseg call core.resume
  dseg call session.close
  ```

  The session finds an STM32N6 with a Cortex-M55 behind access port 1, as it does through the ST-LINK, and D1 is lit
  while the session is open. `chip.info` reports TrustZone, the FPU and the comparators. (On Windows PowerShell, put
  the JSON in single quotes as shown; in `cmd.exe`, use double quotes and escape the inner ones.)
- [ ] **The N6 bench through probe-hs.** In PowerShell on Windows, from the repository root:

  ```powershell
  .\bench\stm32n6\bench.ps1 -Probe <serial> -SpeedKhz 1000
  .\bench\stm32n6\bench.ps1 -Probe <serial> -SkipBuild              # 8000 kHz asked, 4.5 MHz on probe-hs
  .\bench\stm32n6\bench.ps1 -Probe <serial> -SkipBuild -SpeedKhz 18000
  ```

  It runs every check the ST-LINK run does: SRAM reads and writes, 64 KiB timed each way, halt, registers, step and
  resume, loading the bench firmware into SRAM and starting it, symbols, RTT both ways, a breakpoint, and `dseg rtt`
  on its own. Power-cycle the DK between runs if one resets it. Compare the throughput with the ST-LINK's (run the
  bench without `-Probe` for that) and record both. `logs/` next to the script keeps every call and answer.
- [ ] **GDB through probe-hs.** With the bench firmware loaded and running (after a bench run):

  ```sh
  dseg gdb --probe probe:hs-<serial> --speed-khz 4000 --image bench/stm32n6/firmware/target/thumbv8m.main-none-eabihf/release/n6-rtt-bench
  arm-none-eabi-gdb bench/stm32n6/firmware/target/thumbv8m.main-none-eabihf/release/n6-rtt-bench -ex "target extended-remote localhost:3333"
  ```

  In GDB: `monitor status`, `info registers`, `break` on a function in the loop and `continue`, `print
  BENCH_COUNTER`, then `detach`. The firmware keeps running after the detach.

## 7. Further checks (optional)

- **VCOM.** Open the probe's COM port at 115200 baud and connect a 3.3 V UART's TX to J3 pin 17 (VCOM RX) with a
  common ground and VTREF powered (from the target, or `probe-hs-check power on`): its bytes appear in the terminal.
  The probe's own transmit reaches the target (on TDI) only while a debugger holds an SWD session.
- **JTAG.** dseg uses JTAG for RISC-V chips only, but OpenOCD can scan the N6's chain: `openocd -f
  interface/cmsis-dap.cfg -c "transport select jtag" -c "adapter speed 1000" -c init -c scan_chain -c shutdown` should
  report one TAP with an Arm IDCODE. Then try 9000 and 18000, the fastest, where the round trip may take up to 45 ns.
- **Other hosts.** `pyocd list` and OpenOCD's `cmsis-dap` driver should recognise it as a CMSIS-DAP v2 probe by its
  product string, with no configuration.
- **The computer sleeps.** With target power on and a session open (`dseg gdb`), put the computer to sleep. D1 goes out,
  because the probe lets go of the target, nRESET included. D2 stays on as long as the port has power: a target that
  runs from the probe should not restart because the computer sleeps. After waking up, a new session works.
- **An update round trip.** `probe-hs-check bootloader`, then `dfu-util -d 1209:0002 -D probe-hs.bin`: two seconds
  later the new image runs.
- **Pulling the plug.** Unplug the probe in the middle of that `dfu-util -D` and plug it back in: the bootloader waits
  with "Application (there is none)" or, right at the start or the end, the old or the new application runs. The same
  command then completes the update.

## Known gaps

What the board, the firmware and the tools don't do yet, which shows up during bring-up:

- **Rev A's target-power interlock doesn't work. Don't test it.** Q5 takes its reference from the probe's own 3.3 V
  rail, so a target that drives VTREF higher while target power is on pulls that rail up with it, to about 4.9 V from a
  5 V target, past the MCU's 4.0 V absolute maximum, and Q5 never turns the FETs off. The firmware is the only guard: it
  refuses to switch power on while VTREF reads above 0.3 V, and drops `TPWR_EN` within about 10 ms if VTREF goes above
  3.5 V, whatever command it is working on. So on Rev A, switch target power on only for a target with no supply of its
  own, and switch it off before connecting one that has one. Rev B gives target power its own regulator and a load
  switch instead (see the [probe-hs README](../hardware/probe-hs/README.md#target-power)).

- **After an update over USB, the test pads take extra steps.** The bootloader keeps the length and checksum of what it
  wrote, so an application written through the pads later counts as damaged until it is loaded over USB again. The first
  update also write-protects the bootloader, and writing a new one means lifting that first. The
  [firmware README](../firmware/probe/README.md#the-bootloader) has the commands.
- **dseg doesn't read probe-hs's voltages or switch its target power**: `probe.list` shows no VTREF for it, and there
  is no power call. `probe-hs-check` does both until dseg-proto and the host learn the vendor commands.
- **The SWD sampling point** chosen with vendor command `0x83` lasts until the next `DAP_Connect` or `DAP_SWJ_Clock`,
  which go back to the default for the clock.
- **The application (`1209:0001`) and the bootloader (`1209:0002`) use pid.codes test IDs**, which anyone may use
  while testing but which aren't unique. They must be replaced by an allocated pair before boards leave the lab.

## Record for each board

| | Board 1 | Board 2 | Board 3 |
|---|---|---|---|
| Serial number | | | |
| Current at first power, no firmware | | | |
| +3V3 at TP4 | | | |
| First programming (Pi or WCH-LinkE), time to write the bootloader | | | |
| Bootloader: D1 on, enumerates at high speed | | | |
| Application through DFU | | | |
| Application enumerates, four functions | | | |
| VTREF and nRESET read with nothing attached, and with the DK (probe-hs-check against the meter) | | | |
| Target power: VTREF with no load, with 100 mA | | | |
| `DPIDR` on the DK: 0.56, 2.25, 9, 18 MHz, and 36 MHz with normal / late sampling | | | |
| N6 bench at 1, 4.5 and 18 MHz: checks passed | | | |
| SRAM throughput, write / read (and the ST-LINK's) | | | |
| GDB session | | | |
| Anything else | | | |
