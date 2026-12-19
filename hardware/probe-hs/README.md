# probe-hs: a high-speed USB-C debug probe

The next tier up from [probe-lite](../probe-lite/): a two-layer, 64 × 38 mm board aimed at what SEGGER's J-Link
BASE and PLUS do. It has 480 Mbit/s USB, SWD and JTAG clocked from SPI at up to 18 MHz (36 MHz worth trying),
SWO, a virtual COM port, and target I/O from 1.2 to 5.5 V. Parts cost about $2.28 at 1,000 boards and $4.05 for
one. Every fitted part is on the top side, so JLCPCB can assemble it in one pass.

The design is a native Waffle EDA project: open `probe-hs.waffle` in Waffle 0.8.6 or later.

![The schematic, rendered by Waffle](docs/schematic.png)

![The routed board, rendered by Waffle: top copper red, bottom copper blue, the GND pours shaded](docs/board.png)

**Status: schematic done, board routed.** The schematic passes Waffle's ERC, and the routed board passes Waffle's
board check against JLCPCB's 2-layer rules with 0 errors (see [Checks](#checks)). No fab files have been made
yet, no board has been ordered and no firmware exists.

## The target: J-Link BASE and PLUS

SEGGER's figures for the J-Link BASE and PLUS (the two share the same hardware and differ in the software
licences that come with them):

| | J-Link BASE / PLUS | probe-hs |
|---|---|---|
| Host link | USB 2.0 high speed | USB 2.0 high speed (480 Mbit/s PHY in the MCU), USB-C |
| Target interface clock | up to 15 MHz | SPI-driven SWD and JTAG: 18 MHz (144 MHz / 8); 36 MHz (/ 4) to try on 3.3 V targets |
| Download to RAM | up to 1 MB/s | not measured; 18 MHz SWD is enough for about 1 MB/s if firmware keeps the bus busy |
| SWO | up to 30 MHz | UART (NRZ) up to 9 Mbit/s on USART1; Manchester by timer capture |
| VCOM | yes | UART4, on TDI and a separate RX line (see [VCOM](#vcom)) |
| Target voltage | 1.2 to 5 V | 1.2 to 5.5 V (74LVC1T45 on every line) |
| Target power | 5 V on pin 19 of the 20-pin | 3.3 V on VTREF, switched, about 300 mA |
| Connector | 20-pin 2.54 mm | J-Link's 20-pin 2.54 mm and Arm's 10-pin 1.27 mm Cortex Debug, both keyed box headers; the others through the [target adapter](../target-adapter/) |

Source: SEGGER's J-Link model pages, such as the
[J-Link Pro page](https://www.segger.com/products/debug-probes/j-link/models/j-link-pro/), which compares the
models.

## What's on it

| | |
|---|---|
| MCU | WCH CH32V305GBU6: 144 MHz RISC-V, 128 KB flash, 32 KB RAM, USB 2.0 high-speed controller and PHY, QFN-28 4 × 4 mm |
| Clock | 12 MHz crystal (YXC X322512MSB4SI, a JLCPCB basic part) with 22 pF load capacitors |
| Target I/O | six Nexperia 74LVC1T45GW single-bit translators, 1.2 to 5.5 V: SWCLK/TCK, SWDIO/TMS, TDI (and VCOM TX), TDO/SWO, VCOM RX, nTRST |
| Target connectors | Arm's 10-pin Cortex Debug (1.27 mm keyed box header, SMD) and J-Link's 20-pin (2.54 mm keyed box header, through-hole), both fitted |
| Target power | 3.3 V out on VTREF through two back-to-back P-FETs with a soft start |
| Target reset | open-drain pull-down (2N7002) |
| Sensing | VTREF and nRESET halved into ADC pins |
| USB | USB-C receptacle (USB 2.0 pins), 5.1 kΩ Rd on each CC, USBLC6-2SC6 ESD array on D+, D- and VBUS |
| Supply | AMS1117-3.3, 1 A, SOT-223 |
| Other | BOOT button (read by firmware), a red LED, five test pads for first programming with a WCH-LinkE (SWDIO, SWCLK, NRST, 3.3 V, GND) |

The 10-pin header follows Arm's Cortex Debug pinout: 1 VTREF, 2 SWDIO/TMS, 3 GND, 4 SWCLK/TCK, 5 GND, 6 SWO/TDO,
7 key, 8 TDI, 9 GND (GNDDetect), 10 nRESET. The 20-pin header follows J-Link's: 1 VTref, 3 nTRST, 5 TDI, 7 TMS,
9 TCK, 13 TDO, 15 RESET, 17 VCOM RX (DBGRQ on Arm's original), 4 to 20 (even) GND; 2, 11 (RTCK) and 19 (5 V
supply) are left open.

## Why these parts

**The MCU.** The CH32V305GBU6 is the cheapest part I found with a 480 Mbit/s USB controller and its PHY built in:
$0.99 at 1,000 and $1.71 for one at JLCPCB (LCSC C19100608, 19 December 2026, 7,481 in stock). Its SPI1 runs from the 144 MHz bus, so SWD can clock at 18 or 36 MHz from hardware, and USART1, a timer and a
second SPI (for JTAG) sit on pins the 28-pin package brings out.

Two alternatives I looked at: the CH32V205 (192 MHz, high-speed USB) is newer and comes only in LQFP-48 and
larger packages. The CH32V307 adds Ethernet and costs more. The CH32V317, with a 10/100 Ethernet PHY, is the one for a Pro-class probe
(below).

**The crystal.** High-speed USB needs a crystal (the internal oscillator isn't accurate enough). 12 MHz is a
JLCPCB basic part, so it adds no loading fee. The MCU makes its 144 MHz system clock as 12 MHz × 12, and its
USB PHY PLL takes a 3, 4, 5 or 8 MHz reference from the crystal through a / 1 to / 8 divider (WCH's
`ch32v30x_rcc.h`: `RCC_USBPLL_Div1` to `Div8` and `RCC_USBHSPLLCKREFCLK_3M`/`4M`/`5M`/`8M`), so 12 MHz / 3 = 4 MHz.
The crystal is specified for 20 pF; the 22 pF basic capacitors give about 15 pF with stray capacitance, which
pulls it high, typically by well under 100 ppm, inside high-speed USB's ±500 ppm.

**The translators.** As on probe-lite: the 74LVC1T45 runs 1.2 to 5.5 V on both sides and turns both ports off
when either supply is at 0 V. A fifth one brings VCOM RX in from the target, and a sixth drives nTRST (pin 3 of
the 20-pin) from the MCU's spare pin, PD2, with a 100 kΩ pull-up to VTREF on the target side so the TAP is left
out of reset while the probe isn't driving it. TI's 14-pin targets need nTRST high to debug.

**The headers.** Both are keyed box headers, so a ribbon only goes in one way round. The 10-pin (Hong Cheng
HC-JN127-4.9L-2x5PS-02A-Y, LCSC C56143520, $0.15 for one, $0.09 from 340) takes Arm's standard 10-way 1.27 mm
cables, and Tag-Connect's TC2030-CTX cable plugs into it for boards with a TC2030 footprint. The 20-pin (ZHOURI
DC3-2.54-20PAS, C2977593, $0.12 for one, $0.08 from 160) takes the 20-way 2.54 mm ribbons that J-Link and
ST-Link/V2 use, so their 20-to-10-pin adapters work too, and it feeds the [target adapter](../target-adapter/)
for STM32's STDC14, TI's 14-pin, Arm's 20-pin 1.27 mm, Raspberry Pi's 3-pin JST-SH and loose jumper wires.

**The LDO.** High-speed USB and the 144 MHz core draw more than probe-lite's 200 mA XC6206 should carry with a
target on top. The AMS1117-3.3 is a basic part rated 1 A; staying inside a USB 2.0 port's 500 mA leaves about
300 mA for the target. At 350 mA it drops 1.7 V and dissipates 0.6 W, which a SOT-223 handles with its copper
tab.

**ESD.** The USBLC6-2SC6 is made for high-speed USB lines; a probe gets plugged and unplugged far more often
than most boards.

## Cost

Parts at JLCPCB's prices on 19 December 2026 (LCSC part pages):

| Boards | Parts per board |
|---|---|
| 1 | $4.05 |
| 10 | $3.55 |
| 100 | $2.77 |
| 1,000 | $2.28 |

Before the board itself, assembly, and attrition. The MCU is 43% of it. 69 parts are fitted, of 23 part types;
six types are JLCPCB "extended" parts, which add a loading fee per order (about $3 each): the MCU, the USB ESD
array, the translators, the USB-C receptacle and the two box headers. The rest are basic parts. The 20-pin
header is through-hole, so it adds JLCPCB's through-hole assembly step (or one hand-soldered part). Every fitted part
carries its LCSC number in the `LCSC #` parameter.

**Stock and cost check (19 December 2026).** Every part is in JLCPCB's stock. The six target series resistors were
33 Ω, but JLCPCB's basic 33 Ω 0402 (C25105) became pre-order only, with a 10,000-piece minimum, so they are now
22 Ω (C25092, a basic part with millions in stock); either value damps the lines. JLCPCB has no basic or
promotional part (the kinds without a loading fee) for any of the six extended types, so those fees stay. The
cheapest assembly order leaves the 20-pin header off JLCPCB's BOM and has it soldered by hand, which saves about
$9 an order: its loading fee, the hand-soldering charge and the part. Two cheaper makes fit the same footprints and
are worth it in volume, once their datasheets are checked: UMW's USBLC6-2SC6 (C2687116, $0.05 against ST's
$0.16) and lingxingic's SN74LVC1T45DC (C22469932, $0.10 against Nexperia's $0.17, six a board).

## A J-Link Pro-class version (estimate only, not designed)

SEGGER's J-Link Pro adds Ethernet (10/100) to USB, and claims 4 MB/s downloads and a 50 MHz target interface
([J-Link Pro page](https://www.segger.com/products/debug-probes/j-link/models/j-link-pro/)). The cheapest route I
found is the same board with the CH32V305 swapped for a **CH32V317WCU6**: the same family and peripherals, plus
an Ethernet MAC with a 10/100 PHY built in (QFN-68 8 × 8 mm). The datasheet's clock tree feeds the PHY's 60 MHz
from the main crystal through PLL3 (12 MHz × 5), so it should need no second crystal; WCH's reference design
would confirm that before a layout.

| Change from probe-hs | 1 board | 1,000 boards |
|---|---|---|
| CH32V317WCU6 instead of CH32V305GBU6 (C49188393) | +$1.24 | +$0.81 |
| RJ45 jack with magnetics and LEDs, HanRun HR911105A (C12074) | +$1.72 | +$0.90 |
| PHY supply capacitors, LED resistors, a ferrite (estimate) | +$0.05 | +$0.05 |
| **Parts per board** | **about $6.80** | **about $3.90** |

The board grows to fit the RJ45 jack (about 16 × 21 mm). Ethernet's magnetics isolate the network side.

Two options I did not cost in full:

- **Galvanic isolation of the target side.** The J-Link Pro doesn't have it (SEGGER sells a separate isolator).
  It would take two 4-channel 150 Mbit/s digital isolators, three channels one way and one back (Chipanalog
  CA-IS3741HB, C3647120: $1.10 for one, $0.53 at 2,500), a 1 W isolated 5 V converter (B0505S-1WR3, C512048:
  $0.67 for one, a through-hole module) and a second LDO: about $3.10 for one and roughly $1.80 at 1,000. Each
  isolator adds its propagation delay in both directions, so an SWD read's round trip grows and the clock would
  have to drop unless firmware delays its sampling to match.
- **Power over Ethernet** (as on the J-Link Pro PoE): a PD controller and an isolated converter. I haven't priced
  it.

The 50 MHz figure is out of reach on this MCU family with SPI: the SPI divider gives 36 or 72 MHz, and 72 MHz is
past what the GPIOs (rated 50 MHz) and the translators can do reliably. 36 MHz SWD is the realistic ceiling.

## Firmware notes

The MCU's pins (QFN-28, from WCH's CH32V303/305/307/317 datasheet, V3.9):

| Pin | Port | Net | Use |
|---|---|---|---|
| 1, 2 | PD0, PD1 | XTAL_IN, XTAL_OUT | 12 MHz crystal (HSE) |
| 3 | NRST | NRST | 100 nF to GND, test pad |
| 4 | PC2 | nRST_SENSE | ADC channel 12: target nRESET, halved |
| 5 | PC3 | BOOT | button to GND: use the internal pull-up |
| 6 | VIO | +3V3 | I/O supply |
| 7 | PA4 and PA1 | VTREF_SENSE | ADC channel 4 or 1: VTREF, halved. The two ports share this pin: keep both as analog inputs |
| 8 | PA5 | SWCLK_A | SPI1 SCK: SWD clock |
| 9 | PA6 | SWDIO_A | SPI1 MISO: reads SWDIO |
| 10 | PA7 | SWDIO_MOSI | SPI1 MOSI: drives SWDIO through 470 Ω; JTAG TMS as GPIO |
| 11 | PB10 | TGT_OE | high: the probe drives SWCLK and TDI |
| 12 | PB11 | DIO_DIR | high: the probe drives SWDIO |
| 13 | PB12 | TPWR_EN | high: 3.3 V out to the target |
| 14 | PB13 | TCK_SPI2 | SPI2 SCK: JTAG clock, onto SWCLK_A through 220 Ω |
| 15 | PB14 | TDO_A | SPI2 MISO: JTAG TDO |
| 16 | PB15 | TDI_A | SPI2 MOSI: JTAG TDI |
| 17 | PC8 | nRST_DRIVE | high: pulls the target's reset low |
| 18 | PA8 and PC9 | TDO_A | USART1 RX (remap 2): NRZ SWO; TIM1 CH1: Manchester SWO. The two ports share this pin: never make PC9 an output |
| 19, 22 | PA13, PA14 | MCU_SWDIO, MCU_SWCLK | the MCU's own 2-wire debug, to the test pads |
| 23 | PC10 | VCOM_TX | UART4 TX, onto TDI_A through 220 Ω |
| 24 | PC11 | VCOM_RX_A | UART4 RX |
| 25 | PC12 | LED | high: on |
| 26 | PD2 | nTRST_A | target nTRST through its own translator: low holds the target's TAP in reset |
| 27, 28 | PB6, PB7 | USB_DM, USB_DP | USBHS |
| 21, 20, EP | VDD, VSS | +3V3, GND | |

From reset, pull resistors hold everything safe: TGT_OE, DIO_DIR, TPWR_EN and nRST_DRIVE all low, so the
target side only listens, target power is off, and reset is released. Rules for firmware:

1. **One driver per shared line.** SWCLK_A has two sources (PA5 for SWD, PB13 for JTAG) and TDI_A has two (PB15
   for JTAG, PC10 for VCOM). Keep the unused one an input. The 220 Ω resistors limit a mistake to 15 mA.
2. **While TGT_OE is low, PA5, PB13, PB15, PC10 and PD2 are inputs**, as on probe-lite: set the idle levels with the
   internal pulls, raise TGT_OE, then make the active pins outputs.
3. **Check VTREF before powering the target.** Turn TPWR_EN on only when VTREF reads near 0 V.
4. **SWD** runs on SPI1 with DIO_DIR switching direction at the turnaround bits. **JTAG** runs on SPI2 (TCK, TDI,
   TDO) with TMS from PA7 as a GPIO and DIO_DIR high; TMS only changes at the ends of a scan.
5. **Bootloader.** This package has no BOOT0 pin (the datasheet notes that BOOT0 is tied low inside), so the ROM
   bootloader can't be started from a pin. Program the first firmware through the test pads with a WCH-LinkE,
   and put a small USB bootloader of our own at the start of flash, entered by holding BOOT at plug-in.

### VCOM

UART4 sends on the TDI line (in SWD mode TDI is free, which is how J-Link does it on its 20-pin connector) and
receives on its own translator, which goes to pin 17 of the 20-pin header. The 10-pin header has no spare
pin: there, firmware can receive on the SWO line instead (USART1 on PA8), when SWO isn't in use.

## The Waffle project

| File | What it holds |
|---|---|
| `probe-hs.waffle` | the project manifest: open this in Waffle |
| `Schematic.wsch` | one A3 sheet, in blocks: USB-C, ESD and 3.3 V; MCU and crystal; translators; target power; reset and sensing; connectors |
| `Board layout.wpcb` | the board: outline, JLCPCB 2-layer rules and stack-up, every footprint placed and routed, GND poured on both sides |
| `libraries/` | the project library: a symbol and footprint for each part, with manufacturer, part number and LCSC number |
| `docs/` | the two renders above |

As with probe-lite, the project was built through Waffle's own MCP server with the project open in Waffle, so
each step was saved with Waffle's editing commands and redrawn in the open window. `PinHeader_1x07_P2.54mm` in
`libraries/` is unused (the 20-pin header replaced it) and can be deleted in Waffle. The two box headers' library
files keep their first names (`PinHeader_2x05_P1.27mm_SMD`, `PinHeader_2x10_P2.54mm_Vertical`); the footprints in
them are now named `IDC-Header_...`.

**Land patterns.** The QFN-28 comes from Waffle's IPC-7351B wizard with WCH's dimensions (datasheet section 5.2:
4.0 mm body, 0.4 mm pitch, 0.2 mm leads, 2.7 mm exposed pad, which is pad 29 in the footprint). The
SOT-223, the 3225 crystal, SOT-23-6, SOT-23 and SOT-363 also come from the wizard; the SOT-223's
tab is joined to pin 2 and the crystal's two case pads to GND in the footprints' pin maps. The USB-C receptacle
and the button are probe-lite's. The box headers were drawn from their drawings: the 1.27 mm one from Hong
Cheng's (0.74 × 2.5 mm pads, rows 4.0 mm apart, 5.8 mm wide body with the key slot on the pin-1 side), the
2.54 mm one to the usual IDC box header size (1.0 mm drills, 1.7 mm lands, 8.9 × 33 mm body). Two changes came
out of routing: the SOT-363's pin-1 dot sits above pin 1 instead of beside it, where it ran into each
translator's decoupling capacitor, and the test pads' silkscreen ring is a little tighter (0.78 mm radius,
0.15 mm line) so it clears the parts around the reset pad.

**Placement.** USB-C at the left edge with the ESD array beside it and the LDO above. The MCU sits in the
middle-left, turned so the pins that feed the translators face right, with its crystal below-left and its
decoupling capacitors in a ring just clear of the pins. The six translators run down a column at 5 mm pitch,
ordered nTRST, VCOM RX, TDI, TDO, SWDIO, SWCLK from the top so their lines from the MCU don't cross. The 10-pin
header is right of them, turned so its signal row faces the translators, with the target power and reset FETs
below it, and the 20-pin box header runs along the right edge. The BOOT button is near the bottom edge under the
MCU; the 3.3 V and GND test pads are at the top edge by the LDO, and the SWDIO, SWCLK and NRST pads beside the
MCU.

**Routing.** Done in Waffle with its autorouter and by hand, in this order. The USB pair went first, at 0.25 mm
with a 0.15 mm gap as a differential pair: about 15 mm from the USB-C through the ESD array to the MCU, with the
two lines 1 mm apart in length. It isn't impedance-controlled: 90 Ω on a 1.6 mm 2-layer board would take tracks
about 2.4 mm wide, so it is kept short instead. Then the signals at 0.2 mm (0.15 mm where they leave the QFN)
and the power nets (VBUS, +3V3, TPWR_S, VTREF) at 0.4 mm, necking to 0.2 mm at small pads, and GND last, with a
GND pour on both sides and five thermal vias in the MCU's exposed pad. A few lines were drawn by hand where the
router boxed itself in: the MCU's 3.3 V pins to their capacitors, VTREF_SENSE, BOOT (out between pins 4 and 6
and down through two vias to the button) and nTRST, which the router first sent 70 mm round the regulator and
now drops through a via beside the MCU to run 25 mm on the bottom. The router also put 24 vias inside SMD pads;
19 were moved just outside, and the 5 left are listed under Checks. The board has 132 vias (0.6 mm, 0.3 mm
drill) and 371 tracks.

## Checks

From Waffle 0.8.6:

- **ERC:** passes, 0 errors and 2 warnings: NRST and TPWR_G have no driving source. NRST has the MCU's internal
  pull-up and a capacitor; TPWR_G is driven by resistors and a FET's drain, which Waffle doesn't count as
  drivers.
- **Library check** (every part): 0 errors, 0 warnings.
- **Board check** (Waffle's combined ERC, DRC and DFM against the JLCPCB 2-layer preset): 0 errors, and every
  connection routed. The warnings:
  - 74 designators at 0.8 mm, under JLCPCB's 1 mm recommendation, so that they fit between 0402 parts.
  - 42 places where silkscreen is clipped at a via or pad (the fab trims it; nothing is lost but a few
    millimetres of outline).
  - 34 places where tracks meet at 45°, mostly where a pad's stub joins a longer run.
  - 9 starved thermals: GND pads that reach the pour through 1 of their 4 spokes (C12, C15, C17, C18 and C22 pin
    2, U2 and U7 pin 2, and J1's A1 and A12). Each is also joined to GND by a track or a via. The pour's rule
    asks for 1 spoke, not 2, so these are warnings rather than errors.
  - 6 solder mask webs under 0.1 mm: four vias next to pads (C5, R6, U6 and TP2) and two vias side by side at
    the top of U5. The fab opens the mask across the gap; the copper clearances are met.
  - 4 pin-to-pad warnings (USB-C, button, SOT-223 tab, crystal case pads): Waffle's cross check doesn't read a
    footprint's pin map. I checked the board's pad nets: VBUS on A4 and A9, D+ on A6 and B6, D- on A7 and B7;
    the button's BOOT on pads 1 and 2 and GND on 3 and 4; the LDO's tab on +3V3; the crystal's pads 2 and 4 on
    GND.
  - The two ERC warnings above.
  - Hints: 10 vias in SMD pads (the 5 thermal vias in the MCU pad, which are meant to be there, and 5 the router
    left in U6 pin 1, U2 pins 2 and 5, J1 A9 and R25 pin 1, which had no room to move out); the USB pair runs
    11.8 mm uncoupled of the 12 mm the rule allows (the USB-C's crossover and the ESD array's pin spacing split
    it) with 1 mm of length mismatch; two crosstalk hints (VCOM_RX_A beside VCOM_TX for 8 mm, TGT_SWCLK beside
    TGT_SWDIO for 15 mm); C1 is 12 mm from the ESD array's VBUS pin; and the USB-C shield slots have a 0.2 mm
    ring (HRO's pads), just over JLCPCB's 0.18 mm minimum.

## Next steps

- JLCPCB's gerbers, drill, BOM and placement files from Waffle, checked in a gerber viewer before ordering.
- The 5 vias still in pads: ask JLCPCB for plugged (epoxy-filled) vias, or move them by hand in Waffle.

## Known limits

- Not built or tested.
- The USB pair isn't impedance-controlled (see Routing). It is short, which is what makes that tolerable at
  480 Mbit/s, but a 4-layer board would do it properly.
- Download speed and the SWD clock ceiling depend on firmware that doesn't exist yet.
- No ROM bootloader by pin (see Firmware notes, rule 5).
- VCOM RX is only on the 20-pin header (and the adapter's STDC14); on the 10-pin header it has to share the SWO pin.
- Target power is 3.3 V only, about 300 mA, with no current limit beyond the USB port's.

## License

CERN-OHL-P-2.0, like the rest of `hardware/`.
