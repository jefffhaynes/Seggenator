# probe-hs: a high-speed USB-C debug probe

The next tier up from [probe-lite](../probe-lite/): a two-layer, 64 × 38 mm board aimed at what SEGGER's J-Link
BASE and PLUS do. It has 480 Mbit/s USB, SWD and JTAG clocked from SPI at up to 18 MHz (36 MHz worth trying for SWD),
SWO, a virtual COM port, and target I/O from 1.2 to 5.5 V. Parts cost about $2.51 at 1,000 boards and $4.51 for
one. Every fitted part is on the top side, so JLCPCB can assemble it in one pass. Four M2 holes inside the
outline hold it in a 3D-printed case, and a green LED shows when target power is on.

The design is a native Waffle EDA project: open `probe-hs.waffle` in Waffle 0.8.6 or later.

![The schematic, rendered by Waffle](docs/schematic.png)

![The routed board, rendered by Waffle: top copper red, bottom copper blue, the GND pours shaded](docs/board.png)

**Status: Rev A ordered from JLCPCB in December 2026; Rev B designed, not ordered.** Rev A, as ordered, is this
folder as of commit `a5bc049`. A review after ordering found that Rev A's target-power interlock can't work: a
target with its own supply above 3.3 V lifts the MCU's 3.3 V rail past its 4.0 V maximum while target power is
on (see [Target power](#target-power)). On Rev A, switch target power on only for a target with no supply of its
own. Rev B, the design in this folder now, gives target power its own regulator and a load switch instead, and
changes nothing else. Its schematic passes Waffle's ERC, and the routed board passes Waffle's board check
against JLCPCB's 2-layer rules with 0 errors (see [Checks](#checks)). Waffle's JLCPCB job makes the gerbers,
drill, BOM and placement files (see [Ordering](#ordering)). An earlier pre-order review found and fixed a crystal
footprint that put the crystal on the wrong pads, and the placement file's rotations, which differ from
JLCPCB's footprints for 12 parts. The firmware is in [`firmware/probe`](../../firmware/probe/): it runs on a
simulated board, but no real one has run it yet. [`docs/probe-hs-bring-up.md`](../../docs/probe-hs-bring-up.md) is the checklist
for the first boards.

## The target: J-Link BASE and PLUS

SEGGER's figures for the J-Link BASE and PLUS (the two share the same hardware and differ in the software
licences that come with them):

| | J-Link BASE / PLUS | probe-hs |
|---|---|---|
| Host link | USB 2.0 high speed | USB 2.0 high speed (480 Mbit/s PHY in the MCU), USB-C |
| Target interface clock | up to 15 MHz | SPI-driven SWD and JTAG: 18 MHz; SWD at 36 MHz to try on 3.3 V targets |
| Download to RAM | up to 1 MB/s | not measured; 18 MHz SWD is enough for about 1 MB/s if firmware keeps the bus busy |
| SWO | up to 30 MHz | UART (NRZ) up to 4.5 Mbit/s on USART1; Manchester by timer capture |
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
| Clock | 12 MHz crystal (YXC X322512MSB4SI, a JLCPCB basic part) with 33 pF load capacitors |
| Target I/O | six Nexperia 74LVC1T45GW single-bit translators, 1.2 to 5.5 V: SWCLK/TCK, SWDIO/TMS, TDI (and VCOM TX), TDO/SWO, VCOM RX, nTRST |
| Target connectors | Arm's 10-pin Cortex Debug (1.27 mm keyed box header, SMD) and J-Link's 20-pin (2.54 mm keyed box header, through-hole), both fitted |
| Target power | 3.3 V out on VTREF from a regulator of its own (U10) through a TI TPS22917 load switch (U11) with a soft start and reverse-current blocking, and a green LED (see [Target power](#target-power)) |
| Target reset | open-drain pull-down (2N7002) |
| Sensing | VTREF and nRESET halved into ADC pins (nRESET through 1 MΩ + 1 MΩ with a 10 nF filter) |
| USB | USB-C receptacle (USB 2.0 pins), 5.1 kΩ Rd on each CC, USBLC6-2SC6 ESD array on D+, D- and VBUS |
| Supply | two AMS1117-3.3s, 1 A, SOT-223: U1 for the probe, U10 for target power |
| Other | BOOT button (read by firmware), a blue status LED, five test pads for first programming with a WCH-LinkE (SWDIO, SWCLK, NRST, 3.3 V, GND), four M2 mounting holes |

The 10-pin header follows Arm's Cortex Debug pinout: 1 VTREF, 2 SWDIO/TMS, 3 GND, 4 SWCLK/TCK, 5 GND, 6 SWO/TDO,
7 key, 8 TDI, 9 GND (GNDDetect), 10 nRESET. The 20-pin header follows J-Link's: 1 VTref, 3 nTRST, 5 TDI, 7 TMS,
9 TCK, 13 TDO, 15 RESET, 17 VCOM RX (DBGRQ on Arm's original), 4 to 20 (even) GND; 2, 11 (RTCK) and 19 (5 V
supply) are left open.

## Why these parts

**The MCU.** The CH32V305GBU6 is the cheapest part I found with a 480 Mbit/s USB controller and its PHY built in:
$0.99 at 1,000 and $1.71 for one at JLCPCB (LCSC C19100608, 19 December 2026, 7,481 in stock). Its SPI1 divides a 72 MHz bus clock, so SWD can clock at 18 or 36 MHz from hardware, and USART1, a timer and a
second SPI (for JTAG) sit on pins the 28-pin package brings out.

Two alternatives I looked at: the CH32V205 (192 MHz, high-speed USB) is newer and comes only in LQFP-48 and
larger packages. The CH32V307 adds Ethernet and costs more. The CH32V317, with a 10/100 Ethernet PHY, is the one for a Pro-class probe
(below).

**The crystal.** High-speed USB needs a crystal (the internal oscillator isn't accurate enough). 12 MHz is a
JLCPCB basic part, so it adds no loading fee. The MCU makes its 144 MHz system clock as 12 MHz × 12, and its
USB PHY PLL takes a 3, 4, 5 or 8 MHz reference from the crystal through a / 1 to / 8 divider (WCH's
`ch32v30x_rcc.h`: `RCC_USBPLL_Div1` to `Div8` and `RCC_USBHSPLLCKREFCLK_3M`/`4M`/`5M`/`8M`), so 12 MHz / 3 = 4 MHz.
The crystal is specified for 20 pF of load: the two 33 pF basic capacitors in series give 16.5 pF, and the
board's stray capacitance (a few pF) makes up the rest. The first version had 22 pF, which would have pulled
it high by a few tens of ppm; either is well inside high-speed USB's ±500 ppm.

**The translators.** As on probe-lite: the 74LVC1T45 runs 1.2 to 5.5 V on both sides and turns both ports off
when either supply is at 0 V. A fifth one brings VCOM RX in from the target, and a sixth drives nTRST (pin 3 of
the 20-pin) from the MCU's spare pin, PD2, with a 100 kΩ pull-up to VTREF on the target side so the TAP is left
out of reset while the probe isn't driving it. TI's 14-pin targets need nTRST high to debug.

The series resistors between the translators and the headers are 22 Ω, apart from two. nTRST's (R27) is 1 kΩ and
TDI's (R13) is 220 Ω, because the firmware drives those two pins in every session, SWD included: nTRST's
translator is enabled with the others, and TDI doubles as VCOM TX. On a target that uses either pin as a GPIO
(TDI is PA15 on STM32), the larger resistors keep a fight between the two drivers to about 3 mA and 15 mA.
nTRST is static, and 220 Ω still passes TDI at 36 MHz, twice the fastest JTAG clock.

**The headers.** Both are keyed box headers, so a ribbon only goes in one way round. The 10-pin (Hong Cheng
HC-JN127-4.9L-2x5PS-02A-Y, LCSC C56143520, $0.15 for one, $0.09 from 340) takes Arm's standard 10-way 1.27 mm
cables, and Tag-Connect's TC2030-CTX cable plugs into it for boards with a TC2030 footprint. The 20-pin (ZHOURI
DC3-2.54-20PAS, C2977593, $0.12 for one, $0.08 from 160) takes the 20-way 2.54 mm ribbons that J-Link and
ST-Link/V2 use, so their 20-to-10-pin adapters work too, and it feeds the [target adapter](../target-adapter/)
for STM32's STDC14, TI's 14-pin, Arm's 20-pin 1.27 mm, Raspberry Pi's 3-pin JST-SH and loose jumper wires.

**The LDOs.** High-speed USB and the 144 MHz core draw more than probe-lite's 200 mA XC6206 should carry. The
AMS1117-3.3 is a basic part rated 1 A, and Rev B has two: U1 for the probe and U10 for target power alone, so a
target can't reach the MCU's supply whatever it does. Staying inside a USB 2.0 port's 500 mA leaves about 300 mA
for the target. At 300 mA U10 drops 1.7 V and dissipates about 0.5 W; Waffle's thermal map puts its junction at
about 61 °C in 25 °C still air, on the board's copper (warmer inside the case). Both are specified down to no
load, so U10 needs no minimum load while target power is off. Rev A had only U1, which fed target power too.

**The load switch.** TI's TPS22917DBVR (LCSC C2681320, $0.37 for one and $0.19 at 1,000, an extended part):
about 90 mΩ at 3.3 V, an ON pin that takes the MCU's 3.3 V logic, a soft start set by one capacitor, and reverse
blocking, so while it is off a powered target can't feed back into U10 (under 1 µA). One SOT-23-6 and a capacitor
replace Rev A's two P-FETs, the N-FET that drove them and their three resistors and capacitor.

**ESD.** The USBLC6-2SC6 is made for high-speed USB lines; a probe gets plugged and unplugged far more often
than most boards.

## Target power

U10, an AMS1117-3.3 of its own (C25 on its input, C24 on its output), makes TPWR_IN from VBUS, and U11 (TPS22917)
switches TPWR_IN onto VTREF when TPWR_EN is high. C26 decouples U11's input, C27 (1 nF, from CT to its input)
sets the soft start, a few milliseconds to full voltage (TI gives 4 ms at 5 V), and U11's output discharge pin is
left open, so VTREF isn't pulled down when power goes off. R21 (100 kΩ) holds TPWR_EN low while the MCU is in
reset.

- **A target with its own supply.** Nothing a target does to VTREF reaches the MCU's 3.3 V rail: U10 is a
  separate regulator, and the only other parts on VTREF are the six translators' target-side supply pins, the
  100 kΩ pull-ups on the target lines, their decoupling capacitors and the 100 kΩ + 100 kΩ sense divider into the ADC (5 V on VTREF puts 2.5 V on the
  ADC pin). While target power is off, U11 blocks current from VTREF back into TPWR_IN (under 1 µA). If a target
  with a higher supply comes up while target power is on, it lifts TPWR_IN through U11 until the firmware sees
  VTREF above 3.5 V and drops TPWR_EN, within about 10 ms. U11 also cuts itself off if the reverse current
  reaches about 0.5 A. A target on a 3.3 V supply of its own simply runs in parallel with U10 until firmware
  turns target power off.
- **No current limit** beyond U10's own, about 1 A (U11 has none). A short on VTREF loads only U10, which limits
  at about 1 A, and the firmware turns power off when VTREF stays under 3.0 V, after about 20 ms at power-on or
  within about 10 ms later. The probe's own 3.3 V rail doesn't see it, though a weak USB port can sag for those
  milliseconds. Smaller overloads aren't caught: the ADC doesn't see U10's output, so the drop across U11 can't
  be read (Rev A could read the drop across its FETs, to about ±10 mA).
- **The green LED.** D2 (KT-0805G, LCSC C2297) and R31 (1 kΩ) hang off TPWR_EN, so the LED lights whenever
  firmware turns target power on, at about 0.5 to 1 mA. It shows the request, not the output. If the LED is too
  dim behind a case, R31 can be 470 Ω (C25117, already on the BOM as R4) for about twice the current.
- **Rev A** switched the MCU's own 3.3 V rail onto VTREF through two P-FETs, Q1 and Q2 (AO3401A, sources joined),
  driven by Q3 (2N7002) with a soft start from R19, R20 and C19. Its interlock, Q5 (SS8550, PNP, emitter on
  VTREF), had its base held at about 3.0 V from that same 3.3 V rail by R29 and R30. A target driving VTREF to
  5 V therefore pulls the whole rail up through the FETs, to about 4.9 V, the base rises with it, and Q5 never
  turns on: the MCU sits past its 4.0 V absolute maximum until the firmware drops TPWR_EN, up to about 10 ms
  later. On Rev A the firmware's checks are the only protection, so switch target power on only for a target
  with no supply of its own.
- **The nRESET sense divider** is 1 MΩ + 1 MΩ (R25, R26), so it loads a target's reset pull-up by under 2 µA,
  with C23 (10 nF) across the lower leg as a filter (about 5 ms).
- **Raspberry Pi's 3-pin port** on the [target adapter](../target-adapter/) has no VTREF pin. Switching target
  power on gives the translators' target side 3.3 V, the Pi's debug level, so it needs no extra hardware.

## Mounting holes and the case

Four 2.2 mm non-plated holes for M2 screws sit inside the 64 × 38 mm outline. In Waffle's frame (origin at the
board's top-left corner, X right, Y down, mm) they are at (2.5, 10.6), (45.75, 7.5), (50.6, 27.35) and
(3, 35). Each has a 5 mm keep-out circle with no copper on either side, and no part's pads or body comes within
3.5 mm of a hole's centre on either side, so each takes a 7 mm heat-set insert boss in the case, an M2 pan or socket
head (3.8 mm) and a 5 mm washer. The closest parts: the USB-C at 3.58 mm from (2.5, 10.6); the 10-pin header's
body at 3.68 mm from (45.75, 7.5); the 10-pin header's body at 3.53 mm and the 20-pin header's body at 3.55 mm
from (50.6, 27.35), which sits between them; and U10's body at 4.65 mm from (3, 35) (Rev A had nothing within
9 mm of it).

For the case: the 20-pin box header is 8.6 mm tall (ZHOURI's drawing; allow 9), the 10-pin header 4.9 mm and the
USB-C 3.3 mm; every other part is 1.8 mm or less. Both LEDs need a window or a light pipe in the lid: the blue
status LED D1 at (29.3, 7.0) and the green target-power LED D2 at (29.3, 35.0). The BOOT button, SW1, is at
(23, 31).

## Cost

Rev B's parts at JLCPCB's prices on 21 December 2026, each line at the price break for its quantity:

| Boards | Parts per board |
|---|---|
| 1 | $4.51 |
| 10 | $4.01 |
| 100 | $3.03 |
| 1,000 | $2.51 |

Before the board itself, assembly, and attrition, and with the 20-pin header included. The MCU is 36 to 39% of
it. Rev B's target power adds about $0.43 a board for one and $0.23 at 1,000 over Rev A's, most of it the load
switch and the second regulator. 72 parts are fitted (71 by JLCPCB and the 20-pin header by hand), of 27 part
types; eight types are JLCPCB "extended" parts, which add a loading fee per order (about $3 each): the MCU, the
USB ESD array, the translators, the USB-C receptacle, the two box headers, the blue LED and, new in Rev B, the
load switch. The rest are basic parts. The 20-pin header is through-hole, so it adds JLCPCB's through-hole
assembly step (or one hand-soldered part). Every fitted part carries its LCSC number in the `LCSC #`
parameter.

**Stock and cost check (19 December 2026).** Every part is in JLCPCB's stock. The target series resistors were
33 Ω, but JLCPCB's basic 33 Ω 0402 (C25105) became pre-order only, with a 10,000-piece minimum, so four of them
are now 22 Ω (C25092, a basic part with millions in stock); either value damps the lines. nTRST's and TDI's are
1 kΩ and 220 Ω, values already on the BOM (see **The translators** above). The status LED D1 was red (KENTO
KT-0603R, C2286, basic) and is now blue: KENTO's KT-0603B (C2288, 280,000 in stock), an extended part, because
JLCPCB has no basic blue LED. Blue drops about 2.9 V against red's 1.9 V, so D1's resistor R3 went from 1 kΩ to
220 Ω (also on the BOM already), which gives roughly 1.5 to 2 mA from the 3.3 V pin, a little more than the red
LED had. JLCPCB has no basic or
promotional part (the kinds without a loading fee) for any of the seven extended types, so those fees stay. The
cheapest assembly order leaves the 20-pin header off JLCPCB's BOM and has it soldered by hand, which saves about
$9 an order: its loading fee, the hand-soldering charge and the part. Two cheaper makes fit the same footprints and
are worth it in volume, once their datasheets are checked: UMW's USBLC6-2SC6 (C2687116, $0.05 against ST's
$0.16) and lingxingic's SN74LVC1T45DC (C22469932, $0.10 against Nexperia's $0.17, six a board). Check the second one's
supply range: TI's part of that name starts at 1.65 V, which would rule out 1.2 V targets.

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
| 13 | PB12 | TPWR_EN | high: 3.3 V out to the target, and the green LED on |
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
3. **Check VTREF before powering the target.** Turn TPWR_EN on only when VTREF reads near 0 V (see rule 6).
4. **SWD** runs on SPI1 with DIO_DIR switching direction at the turnaround bits. **JTAG** runs on SPI2 (TCK, TDI,
   TDO) with TMS from PA7 as a GPIO and DIO_DIR high; TMS only changes at the ends of a scan.
5. **Bootloader and updates, with no button.** This package has no BOOT0 pin (the datasheet notes that BOOT0 is
   tied low inside), so the ROM bootloader can't be started from a pin. The plan: the first firmware goes on
   through the test pads with a WCH-LinkE, once, and includes a small protected USB bootloader of our own at the
   start of flash. From then on the host tool updates the probe over USB: it sends a "reboot to update" command,
   the firmware leaves a flag in a backup register and resets, and the bootloader sees the flag and stays in update
   mode.
   Holding BOOT while plugging in is only for recovery, if the main firmware is broken.
6. **Target power.** Read VTREF before turning TPWR_EN on, and drop TPWR_EN if VTREF goes above 3.5 V or below
   3.0 V. On Rev B a higher target supply can't reach the MCU's rail, but it holds TPWR_IN up through U11 until
   TPWR_EN drops; on Rev A this check is the only protection the MCU has (see [Target power](#target-power)).
7. **Peripherals want pins that have another use here.** SPI2's NSS pin is PB12, TPWR_EN, so SPI2 runs with NSS in
   software. TIM1's break input is on the same pin and TIM8's is PA6, so neither may use its break function. USART1's
   remap 2 also puts its transmitter on PB15 (TDI) and its CTS on PA5 (SWCLK): both stay off.

### VCOM

UART4 sends on the TDI line (in SWD mode TDI is free, which is how J-Link does it on its 20-pin connector) and
receives on its own translator, which goes to pin 17 of the 20-pin header. The 10-pin header has no spare
pin: there, firmware can receive on the SWO line instead (USART1 on PA8), when SWO isn't in use.

## The Waffle project

| File | What it holds |
|---|---|
| `probe-hs.waffle` | the project manifest: open this in Waffle |
| `Schematic.wsch` | one A3 sheet, in blocks: USB-C, ESD and 3.3 V; MCU and crystal; translators; target power; reset and sensing; connectors. Parts inside a block are joined by wires; net labels only carry nets between blocks, and every net has a name |
| `Board layout.wpcb` | the board: outline, JLCPCB 2-layer rules and stack-up, every footprint placed and routed, GND poured on both sides |
| `libraries/` | the project library: a symbol and footprint for each part, with manufacturer, part number and LCSC number |
| `docs/` | the two renders above |

As with probe-lite, the project was built through Waffle's own MCP server with the project open in Waffle, so
each step was saved with Waffle's editing commands and redrawn in the open window. `PinHeader_1x07_P2.54mm` in
`libraries/` is unused (the 20-pin header replaced it) and can be deleted in Waffle, and so are `AO3401A` and
`PNP transistor, SOT-23` since Rev B (Rev A's target-power FETs and interlock). The two box headers' library
files keep their first names (`PinHeader_2x05_P1.27mm_SMD`, `PinHeader_2x10_P2.54mm_Vertical`); the footprints in
them are now named `IDC-Header_...`.

**Land patterns.** The QFN-28 comes from Waffle's IPC-7351B wizard with WCH's dimensions (datasheet section 5.2:
4.0 mm body, 0.4 mm pitch, 0.2 mm leads, 2.7 mm exposed pad, which is pad 29 in the footprint). The
SOT-223, SOT-23-6, SOT-23 and SOT-363 also come from the wizard, and the SOT-223's tab is joined to pin 2 in its
pin map. The 3225 crystal came from the wizard too, but Waffle 0.8.6's 4-pad 3225 crystal numbers its pads
1 top-left, 2 bottom-left, 3 bottom-right, 4 top-right, where the part (YXC's drawing, and JLCPCB's and KiCad's
footprints) has 1 bottom-left, 2 bottom-right, 3 top-right, 4 top-left. With the wizard's numbering the crystal
sat across the two GND case pads. The footprint now has the part's numbering, with pin 1 marked bottom-left,
and the crystal's two case pads, 2 and 4, are joined to GND in its pin map. The USB-C receptacle
and the button are probe-lite's. The box headers were drawn from their drawings: the 1.27 mm one from Hong
Cheng's (0.74 × 2.5 mm pads, rows 4.0 mm apart, 5.8 mm wide body with the key slot on the pin-1 side), the
2.54 mm one to the usual IDC box header size (1.0 mm drills, 1.7 mm lands, 8.9 × 33 mm body). Two changes came
out of routing: the SOT-363's pin-1 dot sits above pin 1 instead of beside it, where it ran into each
translator's decoupling capacitor, and the test pads' silkscreen ring is a little tighter (0.78 mm radius,
0.15 mm line) so it clears the parts around the reset pad.

**3D models.** Every footprint but the test pads' has a STEP model, which Waffle keeps gzipped in `models/` and
uses in its 3D view and STEP export (for the case). We draw them all ourselves with `tools/models3d/models.py`, at
each package's nominal size: from the makers' drawings for the LEDs (KENTO KT-0603B and KT-0805G), the button (XKB
TS-1187A), the USB-C receptacle (HRO TYPE-C-31-M-12) and both box headers (Hong Cheng HC-JN127-4.9L-2x5PS and
ZHOURI DC3-2.54-20PAS), and from the JEDEC/EIA outlines their datasheets follow for the chip parts, the SOT
packages, the QFN and the crystal. Each model is built on its footprint's own pads, so pin 1 and every lead sit on
their copper, and the script checks that before it writes a file. The models are plain (boxes and extruded
outlines) but true to size, which is what the case needs, and as our own work they fall under this folder's
licence like the rest of the design. Hong Cheng's drawing doesn't number J2's pins, so its key slot follows the
footprint; ZHOURI's marks pin 1 on the slot side, as J3's footprint has it.

**Placement.** USB-C at the left edge with the ESD array beside it, the probe's LDO above and target power's
LDO (U10) below. The MCU sits in the
middle-left, turned so the pins that feed the translators face right, with its crystal below-left and its
decoupling capacitors in a ring just clear of the pins. The six translators run down a column at 5 mm pitch,
ordered nTRST, VCOM RX, TDI, TDO, SWDIO, SWCLK from the top so their lines from the MCU don't cross. The 10-pin
header is right of them, turned so its signal row faces the translators, with the target-power switch U11 and
the reset FET below it, and the 20-pin box header runs along the right edge. The BOOT button is near the bottom edge under the
MCU; the 3.3 V and GND test pads are at the top edge by the LDO, and the SWDIO, SWCLK and NRST pads beside the
MCU. The blue status LED is at the top edge and the green target-power LED straight below it at the bottom edge,
so one style of light pipe serves both; the mounting holes are in the gaps the parts leave (see
[Mounting holes and the case](#mounting-holes-and-the-case)).

**Routing.** Done in Waffle with its autorouter and by hand, in this order. The USB pair went first, at 0.25 mm
with a 0.15 mm gap as a differential pair: about 15 mm from the USB-C through the ESD array to the MCU, with the
two lines 1 mm apart in length. It isn't impedance-controlled: 90 Ω on a 1.6 mm 2-layer board would take tracks
about 2.4 mm wide, so it is kept short instead. Then the signals at 0.2 mm (0.15 mm where they leave the QFN)
and the power nets (VBUS, +3V3, VTREF, and Rev A's TPWR_S) at 0.4 mm, necking to 0.2 mm at small pads, and GND last, with a
GND pour on both sides and five thermal vias in the MCU's exposed pad. A few lines were drawn by hand where the
router boxed itself in: the MCU's 3.3 V pins to their capacitors, VTREF_SENSE, BOOT (out between pins 4 and 6
and down through two vias to the button) and nTRST, which the router first sent 70 mm round the regulator and
now drops through a via beside the MCU to run 25 mm on the bottom. The router also put vias inside SMD pads;
every one was moved just outside, so the only vias left in pads are the five thermal vias in the MCU's exposed
pad. Rev B's target-power parts were placed and routed by hand in Waffle: TPWR_IN runs 0.4 mm on the bottom
along the board's lower edge from U10 to U11, 1 mm wide from U10's tab to C24. The board has 133 vias (0.6 mm,
0.3 mm drill) and 397 tracks.

## Checks

From Waffle 0.8.6, on Rev B as it is now:

- **ERC:** passes, 0 errors and 1 warning: NRST has no driving source. It has the MCU's internal pull-up and a
  capacitor. (Rev A had two more, TPWR_G and TPWR_ILK, nets of the switch Rev B removed.)
- **Schematic layout:** the render was checked for text overlapping text or wires (0 found), and Waffle's
  netlist matches the board net for net (its board update finds nothing to change).
- **DRC:** 0 violations of the 17 JLCPCB 2-layer rules, every connection routed.
- **Target power:** from the netlist, no part joins VTREF or TPWR_IN to the MCU's 3.3 V rail except the six
  translators (VCCA on 3.3 V, VCCB on VTREF, which is how they translate). Waffle's IPC-2152 current check, with
  0.5 A on TPWR_IN and VTREF and 0.6 A on VBUS, passes every track, the warmest rising 1.7 °C; its thermal map
  with U10 dissipating 0.51 W (300 mA) puts U10's junction at about 61 °C in 25 °C still air.
- **Package orientation:** every footprint's pads were matched against the EasyEDA footprint that JLCPCB uses for
  its LCSC part (pad numbers, or pin names for the LEDs and transistors). All match apart from the crystal (fixed,
  see Land patterns) and the rotation each package starts at (see [Ordering](#ordering)). The 10-pin header's
  LCSC part (C56143520) has no EasyEDA footprint; check its pin 1 in JLCPCB's placement preview.
- **Board check** (Waffle's combined ERC, DRC and DFM against the JLCPCB 2-layer preset): 0 errors. The
  warnings:
  - 75 designators at 0.8 mm, under JLCPCB's 1 mm recommendation, so that they fit between 0402 parts.
  - 35 places where silkscreen touches a via's or pad's mask opening (the fab trims it).
  - 112 corners under 90°: 48 "acid trap" notes where a track meets another at 45°, and 64 joins at 45°, mostly
    where a pad's stub meets a longer run or the pour. JLCPCB's etching handles 45°.
  - 13 solder mask webs under 0.1 mm, where a via sits next to a pad (C5, C6, C11, R6, R25, R28, TP2, U6, U8,
    U9) or two vias sit side by side. The fab opens the mask across the gap; the copper clearances are met.
  - 9 starved thermals: GND pads that reach the pour through 1 of their 4 spokes (C12, C15, C17, C18, C22, R26,
    U2 and U7 pin 2, and J1's A1). Each is also joined to GND by a track or a via.
  - 4 annular rings at JLCPCB's 0.2 mm minimum: the USB-C's shield slots (HRO's pads).
  - The 5 thermal vias in the MCU's exposed pad, which are meant to be there (unfilled; JLCPCB can plug them).
  - Hints: the USB pair runs 11.8 mm uncoupled of the 12 mm the rule allows (the USB-C's crossover and the ESD
    array's pin spacing split it) with 1 mm of length mismatch; two crosstalk hints (VCOM_RX_A beside VCOM_TX for
    8.5 mm, TGT_SWCLK beside TGT_SWDIO for 15 mm); the nearest VBUS capacitor (now U10's C25) is 9.2 mm from the
    ESD array's VBUS pin; 7 narrow necks in the top GND pour; and 21 places where a signal crosses a gap in the
    pour or changes layer without a GND via nearby.
- **Judged and left:** C6, the 100 nF on the MCU's I/O supply (pin 6), is 4.7 mm from the pin; there is no free
  spot closer on the top side. The test pad TP3 (NRST) overlaps its neighbours' courtyards by up to about 1 mm;
  their copper is clear, and a probe tip still lands on the pad. Moving TP3 to the bottom side would clear them
  in a later revision. The other courtyard overlaps are 0.05 to 0.7 mm between neighbouring passives.

## Ordering

Waffle's output folder, `probe-hs-outputs/`, isn't in git. In Waffle, run the **JLCPCB order** output job
(revision B; Rev A was ordered from revision A); it writes the gerber and drill zip, the BOM, the placement file
and order notes. Then run
`python tools/jlc_upload.py probe-hs-outputs/jobs/<the job's folder>`, which writes
`BOM-probe-hs-JLC-upload.csv` and `CPL-probe-hs-JLC-upload.csv` beside Waffle's files. Upload those two and
`probe-hs-Gerber.zip`, not Waffle's own BOM and placement file. The script:

- writes the designator ranges out in full (`C8-C22` as `C8,C9,…,C22`): JLCPCB's BOM check reads `C8-C22` as one
  designator and reports that it doesn't exist;
- leaves out the 20-pin header J3 (soldered by hand; it is through-hole) and the five test pads TP1 to TP5 (bare
  pads with no part), which leaves 71 parts of 26 types;
- turns 12 parts to JLCPCB's footprints, whose zero angle differs from Waffle's: +180° for the reset FET Q4
  (SOT-23), the regulators U1 and U10 (SOT-223) and the load switch U11 (SOT-23-6), and −90° for the USB ESD
  array U2 (SOT-23-6), the MCU U3 (QFN-28) and the six translators U4 to U9 (SOT-363). The LEDs, passives, button
  and crystal need no change. Each angle was found by fitting our pads onto JLCPCB's footprint for the LCSC part,
  so the script keys them by LCSC number: U2 and U11 share our SOT-23-6, but JLCPCB's footprints for their two
  parts start 90° apart. (Rev A's upload also turned its SOT-23s Q1 to Q3 and Q5 by +180°.);
- moves J1, the USB-C, 0.11 mm toward its pins, to JLCPCB's footprint origin (X 4.721 mm instead of 4.61 mm).

Rev A was ordered on the quote of 19 December 2026, for five boards (2 layers, 1.6 mm, lead-free HASL, Economic
assembly on the top side, J3 left off), $54.68 before shipping: board $3.20, setup $8.24, stencil $1.55, parts $20.16, six
extended-part loading fees $18.54, assembly $2.08, nitrogen reflow $0.91. The blue LED accounts for $3.31 of it
(its loading fee and parts). JLCPCB's placement check ("Confirm Parts Placement", about $0.45) is worth adding
when ordering, because JLCPCB has no footprint for J2 to show in its preview. An earlier quote put UPS shipping at
$26.19. Economic assembly is only offered once the finish isn't OSP (the default). A Rev B order adds the load
switch's loading fee (about $3) and its part, and drops Rev A's switch parts.

## Next steps

- JLCPCB's placement preview was checked on 19 December 2026 with Rev A's upload files: pin 1 of every part the
  script turns and both LEDs' polarity are right. It has no footprint for the 10-pin header J2, so add the
  placement check when ordering. Before ordering Rev B, check pin 1 of U10 and U11 in the preview the same way.
- Bring up the Rev A boards with [`docs/probe-hs-bring-up.md`](../../docs/probe-hs-bring-up.md), without testing
  the interlock; the firmware, written to the [Firmware notes](#firmware-notes), is in
  [`firmware/probe`](../../firmware/probe/).

## Known limits

- Not built or tested: Rev A is ordered, Rev B isn't.
- Rev A's target-power interlock doesn't work (see [Target power](#target-power)).
- The USB pair isn't impedance-controlled (see Routing). It is short, which is what makes that tolerable at
  480 Mbit/s, but a 4-layer board would do it properly.
- Download speed and the SWD clock ceiling depend on firmware that hasn't run on a board yet.
- No ROM bootloader by pin (see Firmware notes, rule 5).
- VCOM RX is only on the 20-pin header (and the adapter's STDC14); on the 10-pin header it has to share the SWO pin.
- Target power is 3.3 V only, about 300 mA, with no current limit beyond U10's, about 1 A, and the USB port's
  (see [Target power](#target-power)).
- The green LED shows that firmware asked for target power, not that the target has it.
- A target that is off reads 0 V on VTREF, whatever voltage it runs at, so the probe can't tell a 1.8 V target from
  none. That is why 3.3 V only ever goes on when the host asks for it.
- TDI and nTRST share a direction pin with SWCLK, and no GPIO is free to give them their own. So the probe drives them
  in every SWD session (see **The translators**), and the serial port can't send without driving SWCLK and nTRST, too.
- UART-encoded SWO goes up to 4.5 Mbit/s: PA8 reaches only USART1, whose bus clock has to stay at 72 MHz for the ADC.
- The nRESET sense filter, about 5 ms, shows whether reset is held but hides short pulses.
- Left for a later revision: a current limit on target power (a resettable fuse would cost 0.1 to 0.3 V), 5 V on
  pin 19 of the 20-pin through a load switch, a TVS array on the target lines, RTCK, and real current sensing.
  Current sensing was left out because every MCU pin is in use and it needs a shunt, an amplifier and an
  extended-part fee, about $0.40 a board plus about $3 an order.

## License

CERN-OHL-P-2.0, like the rest of `hardware/`.
