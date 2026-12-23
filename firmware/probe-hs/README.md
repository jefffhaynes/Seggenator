# probe-hs firmware

Firmware for [probe-hs](../../hardware/probe-hs/), written before the first boards were ordered to find anything in
the hardware that the software would trip over. It builds, but it has not run: the first boards haven't arrived yet, and
[`docs/probe-hs-bring-up.md`](../../docs/probe-hs-bring-up.md) is the checklist for them. Treat it as a
skeleton whose hot paths (SWD, JTAG, the transfer engine) are written against the real pin map, and whose other
parts are complete enough to size and to show the shape of the finished firmware.

## What it found about the board

Every pin was checked against WCH's CH32V303/305/307/317 datasheet (V3.9, table 3-1 for the QFN-28 pinout and
alternate functions, chapter 4 for electrical limits), WCH's SDK headers (registers, DMA request map, remaps) and
the netlist in `hardware/probe-hs/Board layout.wpcb`. All 24 I/O pins land on the peripheral the design expects.

**Must fix before ordering: nothing.** The pin map, USB high speed on PB6/PB7, the 12 MHz crystal (which the USB
PHY's PLL needs divided by 3 to 4 MHz, a supported reference) and the test pads for first programming (TP1 SWDIO,
TP2 SWCLK, TP3 NRST, TP4 3.3 V, TP5 GND) all work as designed.

**Changed before ordering (resistor values only: same footprints, parts already on the BOM).** Both are on the board
as ordered:

1. **R27 (nTRST series), 22 Ω → 1 kΩ, done** (C11702, as R31). U9's direction pin is `TGT_OE`, shared with
   SWCLK's translator, so the probe drives nTRST high whenever it drives SWCLK, in SWD sessions too. CMSIS-DAP
   leaves nTRST high-impedance in SWD mode, and SWD-only targets often use that pin as a GPIO (PB4 on STM32). If
   the target drives it low, only 22 Ω limits the fight; 1 kΩ keeps it to about 3 mA and nTRST is slow anyway.
2. **R13 (TDI series), 22 Ω → 220 Ω, done** (C25091, as R5 and R6). Same cause through U6: TDI is driven in every SWD
   session (it is also VCOM TX). 220 Ω keeps a fight with a target using that pin (PA15 on STM32) to about 15 mA
   and still passes 36 MHz JTAG and fast UART edges (about 2 ns into 10 pF).

**For a later revision (no effect on this order):**

3. TDI and nTRST should get a direction pin of their own, which would make 1 and 2 unnecessary. No GPIO is free.
   The same coupling means a VCOM-only session (no debugger) must raise `TGT_OE`, which drives SWCLK and nTRST too.
4. NRZ SWO tops out at 4.5 Mbaud. PA8 only reaches USART1, on APB2, and APB2 has to run at 72 MHz rather than
   144 because the ADC's prescaler divides by at most 8 and the ADC clock may not exceed 14 MHz (datasheet table
   4-42). Manchester SWO through timer capture isn't affected.
5. The nRESET sense filter (1 MΩ + 1 MΩ, 10 nF, about 5 ms) shows whether reset is held but hides short pulses.
6. No RTCK, so no adaptive JTAG clocking (only ARM7/9/11-era cores need it).
7. If the cheaper lingxingic SN74LVC1T45DC (C22469932) is ever swapped in for the Nexperia translators, check its
   supply range: the TI-style SN74LVC1T45 is rated from 1.65 V, so the 1.2 V target claim would go.
8. Target power can't tell an unpowered 1.8 V target from no target (both read 0 V on VTREF), so switching
   3.3 V on is always the host's explicit choice; the firmware never does it by itself.

## How the firmware uses the hardware

### Clocks

| Clock | Frequency | Why |
|---|---|---|
| Core | 144 MHz from the 12 MHz crystal (PLL × 12) | USB high speed allows 48, 96 or 144 MHz; 144 gives the most time per SWD bit |
| APB1 (SPI2, UART4) | 144 MHz | |
| APB2 (SPI1, USART1, ADC1, TIM1, TIM8) | 72 MHz | ADC clock limit, see 4 above; SPI1 still reaches 36 MHz |
| ADC | 12 MHz | PCLK2 / 6 |
| USB PHY PLL reference | 4 MHz | crystal / 3 |

### Peripherals

| Function | Peripheral | Pins | DMA |
|---|---|---|---|
| SWD | SPI1, mode 3, LSB first | PA5 SCK, PA6 MISO, PA7 MOSI; PB11 `DIO_DIR` | none (polled) |
| JTAG | SPI2, mode 3, LSB first, late sampling | PB13 SCK, PB14 MISO, PB15 MOSI; PA7 TMS | none (polled) |
| NRZ SWO | USART1 RX, remap 2 | PA8 | DMA1 channel 5, ring of 4 KiB |
| Manchester SWO (not written) | TIM1 CH1 or TIM8 CH4 capture | PA8 or PC9 (same package pin) | DMA1 ch 2 or DMA2 ch 2 |
| VCOM | UART4 | PC10 TX (on TDI), PC11 RX | DMA2 channel 3 for RX, ring of 1 KiB |
| VTREF, nRESET, VDDA | ADC1 channels 4, 12, 17 | PA4 (and PA1), PC2 | none |
| USB | USBHS | PB6, PB7 | its own |

Rules the code keeps (see the hardware README's firmware notes for the board side):

- SPI2's NSS pin is PB12, `TPWR_EN`, so SPI2 runs with software NSS (`SSM`). TIM1's break input is also PB12 and
  TIM8's is PA6, so neither timer enables its break function.
- USART1 remap 2 also puts TX on PB15 (TDI) and CTS on PA5 (SWCLK), so USART1's transmitter and CTS stay off.
- PA4/PA1 and PA8/PC9 share package pins: PA1 and PA4 stay analog, PC9 is never an output.
- Pins switch between GPIO and SPI by one write of a whole `CFGLR`/`CFGHR` word, with the clock pin high, so a
  switch never makes a clock edge.

### LEDs

| LED | Pin | On while |
|---|---|---|
| D1, blue, status | PC12 (`LED`) | the bootloader waits in DFU mode; in the application, a debugger holds a session (CMSIS-DAP's `DAP_HostStatus` "connected", which dseg and most other hosts send on connect and clear on disconnect) |
| D2, green, target power | follows PB12 (`TPWR_EN`) | firmware asks for 3.3 V on VTREF (vendor command `0x80`); it shows the request, not the output, so the firmware drops `TPWR_EN` when VTREF leaves 3.0 to 3.5 V |

So a probe running the application with no debugger attached shows no light; USB enumeration is the sign it runs.

### SWD engine (`src/swd.rs`)

SPI1 sends whole bytes; the odd bits are bit-banged on the same pins. A read is: request byte by SPI, turnaround
and 3-bit acknowledge bit-banged, 32 data bits by SPI, parity and turnaround bit-banged. At each turnaround PA7
becomes an input before `DIO_DIR` goes low, so R4 never carries current while the target drives; when the probe
takes the line back, R4 limits the moment of overlap to a few mA. SWD doesn't care how long SWCLK pauses between
edges, so stopping the SPI between phases is legal.

Clocks: 36, 18, 9, 4.5, 2.25, 1.125, 0.5625 and 0.28125 MHz from SPI1, bit-banged below that. The read data comes
back after a round trip through two translators and the target's output delay, roughly 15 to 35 ns:

| Clock | Normal sampling (needs round trip < T − 10 ns) | Late sampling, `HSRXEN` (needs T/2 − 4 < round trip < 1.5 T − 10 ns) |
|---|---|---|
| 36 MHz (T = 27.8 ns) | < 17.8 ns: only short round trips | 9.9 to 31.7 ns: most 3.3 V targets |
| 18 MHz | < 45.6 ns: every target | 23.8 to 73 ns |
| 9 MHz and below | every target | not needed |

So 18 MHz should work everywhere and 36 MHz on most 3.3 V targets with late sampling. The firmware picks late
sampling by default above 18 MHz, and vendor command `0x83` lets the host choose, so a host can try both by reading
`DPIDR`. At 1.2 to 1.8 V the translators are slower and the host should fall back. The estimated cost of one
32-bit access is 2.5 to 3.5 µs at 18 to 36 MHz, which would be 1.1 to 1.6 MB/s for block reads; not measured.

### JTAG engine (`src/jtag.rs`)

SPI2 shifts the whole bytes of a scan with TMS low; state changes and the last bit of each scan (TMS high) are
bit-banged. TDO changes on the falling edge, so JTAG always uses SPI2's late sampling, which gives the round trip a
whole clock less 10 ns: 18 MHz is safe, 36 MHz needs a short round trip. JTAG-DP accesses, scan chains of up to 8
devices, IDCODE reads and raw sequences are implemented.

### Host interfaces

One USB high-speed composite device (pid.codes test IDs `1209:0001`, to be replaced before boards leave the lab; the
bootloader enumerates as `1209:0002`):

| Function | Notes |
|---|---|
| CMSIS-DAP v2 | Vendor interface with bulk OUT, IN and a trace IN endpoint, WinUSB descriptors and the standard GUID. 512-byte packets. Commands: Info, HostStatus, Connect, Disconnect, TransferConfigure, Transfer (with value match), TransferBlock, WriteABORT, Delay, ResetTarget, SWJ_Pins/Clock/Sequence, SWD_Configure/Sequence, JTAG_Sequence/Configure/IDCODE, SWO Transport/Mode/Baudrate/Control/Status/ExtendedStatus/Data, Execute/QueueCommands. Vendor commands: `0x80` target power, `0x81` voltages, `0x82` reboot into the bootloader, `0x83` SWD sampling point |
| Native protocol | Vendor interface, string "probe-hs native", its own WinUSB GUID. Serves every `dseg-proto` command; frames up to 2 KiB |
| VCOM | CDC-ACM bridged to UART4, baud rate from the host's line coding |
| DFU runtime | `dfu-util -e` (or vendor command `0x82`) restarts into the bootloader. The probe detaches by itself, because libusb can't reset the bus through WinUSB |

On Windows nothing needs a driver installed. Microsoft OS 2.0 descriptors have Windows bind its own WinUSB driver to the
CMSIS-DAP, native and DFU interfaces, and to the bootloader; VCOM uses Windows' own serial driver. Not yet tried on a
board.

Both debug interfaces share one transfer engine (`src/probe.rs`), behind one lock. It hides the posted-read
pipeline (access-port reads over SWD, every read over JTAG) and reads `RDBUFF` after a batch's last write so a
fault there is reported.

`dseg-proto` will need commands for what only CMSIS-DAP has today: target power, SWO, VCOM settings and reboot to
update. They are left to a change in that crate.

### Bootloader (`../probe-hs-boot`)

The QFN-28 package ties BOOT0 low inside, so WCH's ROM bootloader can't be reached from a pin. The first programming
goes through the test pads with a WCH-LinkE (`wlink`) or a Raspberry Pi ([`../pi-funprog`](../pi-funprog/)), once,
and puts on this bootloader; after that, updates go over USB with standard DFU (`dfu-util`).

- At reset the bootloader stays in DFU mode if the application asked for it (a magic value in backup registers 1
  and 2, which survive a reset but not a power cycle), if BOOT (PC3) is held, or if the application area doesn't
  start with a jump. Otherwise it jumps to the application before touching any clock or peripheral.
- In DFU mode it runs at 96 MHz: flash programming needs the flash clock (HCLK / 2) at or below 60 MHz, and WCH
  notes that above 120 MHz even reading the non-zero-wait flash needs the core clock halved.
- It writes 256-byte pages in WCH's fast mode, erasing the application's first page first so an interrupted update
  leaves the probe in the bootloader.
- Erased flash on this chip reads `0xE339E339`, not all ones; the validity check knows that.
- Still to do: write-protect the bootloader's 32 KiB through the option bytes (`FLASH_WPR`, 4 KiB per bit) during
  first programming, and a CRC over the application.

`src/handoff.rs` holds the layout and the request flag; both crates compile it, so they can't disagree.

## Flash and RAM

Measured from release builds (`llvm-size`):

| | Flash | RAM |
|---|---|---|
| Bootloader | 24.8 KiB of its 32 KiB | 5.0 KiB |
| Application | 55.9 KiB of its 96 KiB | 24.6 KiB static, leaving about 7.4 KiB of the 32 KiB for the stack |

| Flash range | Contents |
|---|---|
| `0x0000_0000`..`0x0000_8000` | bootloader |
| `0x0000_8000`..`0x0002_0000` | application |

Both fit in the first 128 KiB, the zero-wait flash; code above that would run slower and, at 144 MHz, can't be read
without halving the core clock. The application's largest RAM users are the USB endpoint buffers (4.5 KiB, 512 bytes
for each of 9 endpoints), the native protocol's frame and response buffers (4 KiB plus 2 KiB for read values), the
SWO ring (4 KiB) and the VCOM ring (1 KiB). RAM is the tighter budget: the native buffers or the SWO ring are where
to save if it runs short.

## Not done yet

- Manchester SWO (timer capture), and a DMA-driven SWD engine if polling turns out to be the bottleneck.
- `DAP_SWJ_Pins` only drives pins the active mode leaves as GPIOs, and reads nRESET through its slow divider.
- VCOM TX reaches the target only while `TGT_OE` is high; a VCOM-only mode that raises it is not written.
- Target power waits for the rail without yielding (20 ms), which stalls the other tasks briefly.
- After a DFU download the bootloader stays in DFU mode until the probe is replugged: it is manifestation-tolerant, and
  a USB reset in that state doesn't restart it.
- No tests on hardware, so none of the timing above is measured.

## Building and flashing

```sh
cargo build --release                 # target/riscv32imafc-unknown-none-elf/release/probe-hs
rust-objcopy -O binary target/riscv32imafc-unknown-none-elf/release/probe-hs probe-hs.bin
dfu-util -D probe-hs.bin              # once the bootloader is on the board; replug afterwards
```

`rust-objcopy` comes with `cargo install cargo-binutils`; `make images` in [`../pi-funprog`](../pi-funprog/) uses the
`llvm-objcopy` that the toolchain's `llvm-tools` component installs instead, and builds both images.

The bootloader goes on first, through the test pads: `cargo run --release` in `../probe-hs-boot` calls
`wlink flash` for a WCH-LinkE. Without one, [`../pi-funprog`](../pi-funprog/) programs both images from a Raspberry
Pi's GPIO pins.

`cargo run -p dseg-core --example probe-hs-check`, from the repository root, checks a programmed board over CMSIS-DAP:
its identity, voltages, target power, the status LED and a `DPIDR` read.
[`docs/probe-hs-bring-up.md`](../../docs/probe-hs-bring-up.md) is the full checklist for a new board.
