# probe-lite: a low-cost USB-C debug probe

A two-layer, 51.5 × 20 mm board that gives the host library a probe of its own: SWD, JTAG and SWO for targets
from 1.2 to 5.5 V, over full-speed USB on a USB-C connector, for about $1.10 in parts at 1,000 boards and $2 for
one. Every part is on the top side, so JLCPCB can assemble it in one pass.

The design is a native Waffle EDA project: open `probe-lite.waffle` in Waffle 0.8.6 or
later.

![The schematic, rendered by Waffle](docs/schematic.png)

![The board with every part placed, before routing, rendered by Waffle](docs/board-placement.png)

**Status: schematic done, parts placed, not routed.** The schematic passes Waffle's ERC and every footprint is
placed on the board with JLCPCB's 2-layer rules applied (see [Checks](#checks)). Routing was left out on purpose,
so there are no fab files yet, no board has been ordered and no firmware exists.

## What's on it

| | |
|---|---|
| MCU | WCH CH32X035F8U6: 48 MHz RISC-V, 62 KB flash, 20 KB RAM, full-speed USB with its PHY, run from the internal 48 MHz oscillator (no crystal), QFN-20 3 × 3 mm |
| Target I/O | four Nexperia 74LVC1T45GW single-bit translators, 1.2 to 5.5 V on each side: SWCLK/TCK, SWDIO/TMS, TDI, TDO/SWO |
| Target connectors | Arm's 10-pin Cortex Debug header (1.27 mm, SMD, fitted), and the same signals on a 7-pin 2.54 mm row for jumper wires (left unfitted) |
| Target power | 3.3 V out on VTREF through two back-to-back P-FETs with a soft start, about 100 mA |
| Target reset | open-drain pull-down (2N7002), so the target's own pull-up and reset button still work |
| Sensing | VTREF and nRESET halved into two ADC pins |
| USB | USB-C receptacle (USB 2.0 pins only), 5.1 kΩ Rd on each CC so any USB-C source gives 5 V |
| Supply | XC6206 3.3 V LDO, 200 mA |
| Other | BOOT button for the MCU's ROM USB bootloader, a red LED, and four test pads for the MCU's own 2-wire debug (WCH-LinkE) |

The connector pinout follows Arm's Cortex Debug connector: 1 VTREF, 2 SWDIO/TMS, 3 GND, 4 SWCLK/TCK, 5 GND,
6 SWO/TDO, 7 key, 8 TDI, 9 GND (GNDDetect), 10 nRESET. The 2.54 mm row reads, top to bottom, VTREF, SWDIO, SWCLK,
TDO, TDI, nRESET, GND.

## Why these parts

**The MCU.** The CH32X035F8U6 is about the cheapest part that still has a USB device controller and PHY and needs
no crystal: $0.27 at 1,000 and $0.54 for one at JLCPCB (LCSC C42442062, December 2026). The CH32X035 has no
crystal input at all; its USB runs from the internal oscillator. It also has SPI1 for SWD at up to 24 MHz
(datasheet table 3-20), a USART for SWO and a timer for Manchester SWO, all on pins the 20-pin package brings out.
The datasheet's note that some lots can't use ADC channels 3, 7, 11 and 15 or I2C doesn't touch this board: the
ADC uses channels 0 and 1 and there is no I2C.

**The translators.** A probe for 1.2 to 5 V targets needs real level translation, not resistors. The 74LVC1T45
is the cheapest translator I found that runs 1.2 to 5.5 V on both sides, and with either supply at 0 V both its
ports turn off, so an unpowered target is never driven. One per signal lets each line turn around on its own.
They're the largest cost on the board after the MCU: $0.36 for the four at 1,000.

**Target power.** Two P-FETs source to source block current in both directions when off, even when the target
runs from its own 5 V. The 10 kΩ and 100 nF slow the gate to about a millisecond, so a target's capacitors don't
pull the probe's 3.3 V down as it turns on. The XC6206 gives 200 mA in all; the probe itself takes about 15 mA, so
budget about 100 mA for a target (at 100 mA the LDO drops 1.7 V and dissipates 0.17 W).

**Left out on purpose.** No USB ESD array (a USBLC6-2SC6, LCSC C7519, fits on D+ and D- if wanted); no series
resistors on D+ and D-, since the traces will be a few millimetres long; no crystal.

## Full speed or high speed USB

This board is full speed (12 Mbit/s). High speed (480 Mbit/s) was the alternative, and the two differ in what
they give up:

| | Full speed (this board) | High speed |
|---|---|---|
| Bulk throughput | about 1.2 MB/s in theory (19 packets of 64 bytes per 1 ms frame), 0.8 to 1 MB/s in practice | about 53 MB/s in theory, 30 to 40 MB/s in practice |
| Scheduling interval | 1 ms frames | 125 µs microframes |
| A command and its reply, when the next command depends on it | about 1 ms | about 125 to 250 µs |
| A suitable MCU | CH32X035F8U6, $0.27, no crystal | CH32V305FBP6, $1.10 at 1,000 to $1.86 for one, TSSOP-20, plus a crystal |
| Board | any two-layer layout | 90 Ω differential pair, with more care on two layers |

**What full speed gives up.** USB caps throughput at roughly what SWD delivers at 8 to 10 MHz, so a faster SWD
clock doesn't speed up bulk memory reads or RAM downloads. Large downloads (RAM, external flash) run at well under
1 MB/s, where J-Link-class probes do several MB/s; programming internal flash is usually limited by the target's
flash, not by USB. SWO is limited to what the USART takes (about 3 Mbit/s at 48 MHz, to be checked against the
reference manual), well inside full speed. Each round trip that can't be batched costs about a millisecond, which
matters for chatty work like single-stepping, polling a halted core, or RTT polling at a high rate.

**What high speed gives up.** Cost: about $1 more per board at 1,000 for the MCU, plus a crystal and its
capacitors, and a larger package. Board: the USB pair needs impedance control. Firmware: ch32-hal has a USBHS
driver, but I found no CH32V305 USB example, while there is one for the CH32X035 (below).

The protocol batches register operations into one transfer, which is what makes full speed workable: a batch
turns many dependent round trips into one. Full speed is the right first board. If measurements on real targets
show the probe waiting on USB, a high-speed variant on the CH32V305 is the next step. The RP2040 ($0.69 at volume
to $1.14 for one, plus QSPI flash and a 12 MHz crystal) and RP2350 sit between the two: still full speed, but PIO
can run SWD and JTAG at the bit level, and embassy-rp is mature.

## Cost

Parts at JLCPCB's prices on 18 December 2026 (LCSC part pages):

| Boards | Parts per board |
|---|---|
| 1 | $1.99 |
| 10 | $1.88 |
| 100 | $1.39 |
| 1,000 | $1.08 |

Before the board itself, assembly, and attrition. Four of the 19 part types are JLCPCB "extended" parts, which add
a loading fee per order (about $3 each): the MCU, the translators, the USB-C receptacle (C165948) and the 1.27 mm
header (C3975188). The rest are basic parts. Check stock when ordering. Every fitted part carries its LCSC number
in the `LCSC #` parameter.

Ways to cut cost further, each with what it gives up:

- 3.3 V targets only: drop the four translators and their capacitors ($0.36 at 1,000, and one loading fee).
- Drop the 1.27 mm header and fit the 2.54 mm row instead ($0.10, and one loading fee).
- Drop target power: the two P-FETs, the 2N7002 and four passives (about $0.12).

## Firmware notes

The MCU's pins:

| Pin | Net | Use |
|---|---|---|
| PA0 | nRST_SENSE | ADC channel 0: target nRESET, halved |
| PA1 | VTREF_SENSE | ADC channel 1: VTREF, halved (5 V reads 2.5 V) |
| PA2 | TDI_A | USART2 TX: JTAG TDI, or UART TX to the target |
| PA3 | TDO_A | USART2 RX: NRZ SWO or UART RX; TIM2 CH4 to time Manchester SWO; JTAG TDO |
| PA4 | DIO_DIR | high: the probe drives SWDIO |
| PA5 | SWCLK_A | SPI1 SCK, or bit-banged |
| PA6 | SWDIO_A | SPI1 MISO: reads SWDIO |
| PA7 | SWDIO_MOSI | SPI1 MOSI: drives SWDIO through 470 Ω |
| PB0 | TGT_OE | high: the probe drives SWCLK and TDI |
| PB1 | TPWR_EN | high: 3.3 V out to the target |
| PB3 | nRST_DRIVE | high: pulls the target's reset low |
| PB11 | LED | high: on |
| PC16, PC17 | USB_DM, USB_DP | USBFS |
| PC18, PC19 | MCU_SWDIO, MCU_SWCLK | the MCU's own debug, to the test pads |
| PB12, PC14, PC15 | unused | set as pulled-up inputs (PC14 and PC15 are the chip's USB PD CC pins, unused here) |

From reset, pull resistors hold everything safe: TGT_OE, DIO_DIR, TPWR_EN and nRST_DRIVE all low, so the
target side only listens, target power is off, and reset is released. Firmware should keep to these rules:

1. **While TGT_OE is low, PA5 and PA2 are inputs.** With TGT_OE low, the SWCLK and TDI translators drive their
   MCU side from the target side. Set PA5's and PA2's internal pulls to their idle levels (SWCLK low, TDI high),
   raise TGT_OE, then make them outputs. PA6 is always an input; PA7 drives SWDIO through 470 Ω, so leaving MOSI
   on into a read costs at most 7 mA, not a short.
2. **Check VTREF before powering the target.** Turn TPWR_EN on only when VTREF reads near 0 V. With a target
   powered from its own supply, turning it on would tie that supply to the probe's 3.3 V.
3. **SWD** runs on SPI1 with DIO_DIR switching direction at the turnaround bits. **JTAG** is bit-banged: TCK on
   PA5, TMS on PA7 with DIO_DIR high, TDI on PA2, TDO on PA3.
4. **USB** must run from the internal oscillator, which WCH's examples and ch32-hal both do. The datasheet gives
   the HSI as ±0.8% typical after calibration (table 3-9), wider on paper than full speed's ±0.25%; WCH sells the
   part for crystal-less USB, but this is the first thing to check on the bench, across a few hosts. Firmware can
   trim the oscillator against the host's 1 ms start-of-frame packets if needed.
5. **Bootloader:** hold BOOT while plugging in. That pulls D+ (PC17) high at power-up, which starts the ROM's USB
   bootloader (datasheet table 2-1, note 8); WCH's tools (or wchisp) load firmware over USB.

For Rust, ch32-hal has an embassy-usb example for the CH32X035
([examples/ch32x035/src/bin/usbd.rs](https://github.com/ch32-rs/ch32-hal/blob/main/examples/ch32x035/src/bin/usbd.rs),
a CDC serial device on USBFS at 48 MHz from the HSI, on the same PC16 and PC17 pins). I haven't run it. WCH's own
C examples are in [openwch/ch32x035](https://github.com/openwch/ch32x035) under EVT/EXAM/USB/USBFS.

## The Waffle project

| File | What it holds |
|---|---|
| `probe-lite.waffle` | the project manifest: open this in Waffle |
| `Schematic.wsch` | one A3 sheet, laid out in blocks: USB-C and 3.3 V, MCU, translators, target power, reset and sensing, connectors |
| `Board layout.wpcb` | the board: outline, JLCPCB 2-layer rules and stack-up, every footprint placed |
| `libraries/` | the project library: a symbol and footprint for each part, with manufacturer, part number and LCSC number |
| `docs/` | the two renders above |

The project was built through Waffle's own MCP server (`mcp/server.py` in the Waffle install) with the project
open in Waffle, so each step was saved with Waffle's own editing commands and redrawn in the open window. The
Waffle project is the source of the design: edit it in Waffle.

**Land patterns.** The QFN-20, SOT-23, SOT-363 and the two headers come from Waffle's IPC-7351B footprint wizard.
The QFN's exposed pad has a 0.6 mm centre paste window and four side windows instead of one full paste opening,
to keep solder off the four thermal vias. The USB-C receptacle follows HRO's recommended land pattern for the
TYPE-C-31-M-12, with its pin numbering (the paired VBUS and GND lands carry both pin numbers, and the pin map
puts D+ on A6 and B6 and D- on A7 and B7). The button follows XKB's drawing for the TS-1187A, with pins 1 and 2,
and 3 and 4, joined.

**Placement.** USB-C at the left edge, the MCU beside it with the LDO above, the four translators in a column in
the order of the Cortex header's signals (SWDIO, SWCLK, TDO, TDI) with their two supply capacitors and series
resistors around each, the target power switch and reset FETs and the BOOT button in the middle, and the two
target connectors at the right edge. The decoupling capacitors sit next to the pins they serve (Waffle's
support-part placement), and the test pads run along the bottom edge.

## Checks

What each check shows, from Waffle 0.8.6:

- **ERC:** passes, 0 errors and 1 warning: TPWR_G has no driving source. Only the 100 kΩ, the 10 kΩ and the
  2N7002 drive the P-FET gates, and Waffle doesn't count resistors or a FET's drain as drivers.
- **Library check** (every part): 0 errors, 0 warnings.
- **Board check** (Waffle's combined ERC, DRC and DFM against the JLCPCB 2-layer preset): 0 errors. The warnings:
  - 135 unrouted connections: routing was left out on purpose.
  - 55 designators at 0.8 mm, under JLCPCB's 1 mm recommendation, so that they fit between 0402 parts. JLCPCB
    prints them, perhaps less sharply; hide them if that matters.
  - 2 pin-to-pad warnings for the USB-C receptacle and the button: Waffle's cross check doesn't read a
    footprint's pin map, where one symbol pin goes to several pads. The board's pads carry the right nets (D+ on
    A6 and B6, VBUS on A4 and A9, the button's +3V3 on pads 1 and 2 and BOOT on 3 and 4).
  - Hints: the four thermal vias in the MCU's pad and the four USB-C shield slots (HRO's pads) have a 0.2 mm
    ring, just over JLCPCB's 0.18 mm minimum, and Waffle suggests making USB_DP and USB_DM a differential pair,
    which routing should do.

## Next steps

- Route the board (2 layers, ground pour on the bottom, the USB pair short and together).
- Then JLCPCB's gerbers, BOM and placement file from Waffle, and an orientation check in JLCPCB's preview.

## Known limits

- Not routed, built or tested.
- No USB ESD protection.
- Target power is limited to about 100 mA by the LDO.
- USB from the internal oscillator is the design's main bet (see Firmware notes, rule 4).

## License

CERN-OHL-P-2.0, like the rest of `hardware/`.
