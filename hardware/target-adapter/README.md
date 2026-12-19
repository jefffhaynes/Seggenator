# target-adapter: one ribbon to the common debug headers

A passive two-layer board, 46 × 42 mm, for targets that don't have the 10-pin Cortex Debug header that
[probe-hs](../probe-hs/) plugs into directly. A straight 20-way 2.54 mm IDC ribbon (pin 1 to pin 1, as J-Link
uses) runs from probe-hs's 20-pin J-Link header to J1 here, and the same signals come out on five headers:

| | Header | For | Part (LCSC) | One board |
|---|---|---|---|---|
| J1 | 2 × 10, 2.54 mm, keyed box, through-hole | from the probe: J-Link's 20-pin layout | ZHOURI DC3-2.54-20PAS (C2977593) | $0.12 |
| J2 | 2 × 7, 1.27 mm, keyed box, SMD | STM32's STDC14, with the virtual COM port (STLINK-V3) | Hong Cheng HC-JN127-4.9L-2x7PS-02A-Y (C56143522) | $0.18 |
| J3 | 2 × 7, 2.54 mm, keyed box, through-hole | TI's 14-pin JTAG, as on TI's XDS probes' 14-pin cables | ZHOURI DC3-2.54-14PAS (C2977595) | $0.09 |
| J4 | 2 × 10, 1.27 mm, keyed box, SMD | Arm's 20-pin Cortex Debug+ETM, without trace | Hong Cheng HC-JN127-4.9L-2x10PS-02A-Y (C56143524) | $0.24 |
| J5 | 3-pin JST SH, 1.0 mm, side entry, at the board edge | Raspberry Pi's 3-pin debug connector (Pico H and later boards; the Debug Probe's cable) | JST SM03B-SRSS-TB (C160403) | $0.19 |
| J6 | 1 × 10, 2.54 mm pin row, names on the silkscreen | jumper wires to anything else | XFCN PZ254V-11-10P (C492409) | $0.06 |

Parts come to about $0.89 for one board (JLCPCB's prices on 19 December 2026). All six are JLCPCB "extended"
parts, and three are through-hole, so for a few boards hand-soldering the connectors is cheaper than assembly.
J2 and J4 had 267 and 220 in stock that day.

The design is a native Waffle EDA project: open `target-adapter.waffle` in Waffle 0.8.6 or later.

![The schematic, rendered by Waffle](docs/schematic.png)

![The routed board, rendered by Waffle: top copper red, bottom copper blue, the GND pours shaded](docs/board.png)

**Status: routed, with 0 errors in Waffle's board check.** No fab files have been made yet and no board has been
ordered.

## Pinout

Every header is wired in parallel; the numbers are each header's pins.

| Signal | J1 (from probe) | J2 STDC14 | J3 TI 14 | J4 Cortex 20 | J5 RPi | J6 row (silkscreen) |
|---|---|---|---|---|---|---|
| VTREF (target voltage) | 1 | 3 (T_VCC) | 5 (VTRef) | 1 | – | 1 (VTREF) |
| SWDIO / TMS | 7 | 4 | 1 | 2 | 3 (SD) | 3 (SWDIO) |
| SWCLK / TCK | 9 | 6 | 11 | 4 | 1 (SC) | 4 (SWCLK) |
| SWO / TDO | 13 | 8 | 7 | 6 | – | 5 (SWO) |
| TDI, and VCOM TX in SWD mode | 5 | 10 (TDI) and 13 (T_VCP_RX) | 3 | 8 | – | 6 (TDI) |
| nRESET | 15 | 12 | – | 10 | – | 7 (nRST) |
| nTRST | 3 | – | 2 | – | – | 8 (nTRST) |
| VCOM RX (from the target's TX) | 17 | 14 (T_VCP_TX) | – | – | – | 9 (RX) |
| GND | 4 to 20, even | 5, 7, 11 (GNDDetect) | 4 (TDIS), 8, 10, 12 | 3, 5, 9 (GNDDetect), 15, 17, 19 | 2 and the shell | 2, 10 |
| Not connected | 2, 11 (RTCK), 19 (5 V) | 1, 2, 9 | 6 (key), 9 (RTCK), 13, 14 (EMU0, EMU1) | 7 (key), 11, 13, 12 and 14 to 20 (trace) | – | – |

Sources: TI's [JTAG connectors and pinout](https://software-dl.ti.com/ccs/esd/documents/xdsdebugprobes/emu_jtag_connectors.html)
page for the TI 14-pin and Arm 20-pin Cortex Debug+ETM columns; ST's STDC14 pinout in the STLINK-V3SET user manual (UM2448)
(pins 3 to 12 are Arm's 10-pin, 13 T_VCP_RX, 14 T_VCP_TX); Raspberry Pi's
[3-pin debug connector specification](https://datasheets.raspberrypi.com/debug/debug-connector-specification.pdf)
(1 SC, 2 GND, 3 SD). J4's pins 11 and 13 are "GND/TgtPwr+Cap" in Arm's table; they are left open so the adapter
never ties a target's power pin to ground.

## Things to know

- **One target at a time.** The headers are all in parallel, so two targets plugged in at once are wired
  together.
- **VCOM.** In SWD mode probe-hs sends its serial port on TDI and receives on pin 17, as J-Link does. On STDC14
  that means T_VCP_RX and TDI share a line: a target's TDI pin is unused in SWD mode, and in JTAG mode its VCP
  receiver sees JTAG data, so don't use the serial port while debugging over JTAG.
- **VTREF carries the probe's 3.3 V when target power is switched on in probe-hs**, to every header's VTREF pin.
  Nothing on the 20-pin's pin 19 (J-Link's 5 V) is passed through.
- **Key pins.** The box headers have all their pins. TI's 14-pin (pin 6) and Arm's 1.27 mm headers (pin 7)
  reserve a key position; if a cable has that hole plugged, pull or clip that pin from J3 or J4. Neither pin is
  wired.
- **nTRST** reaches the TI 14-pin and the jumper row; probe-hs holds it high through a pull-up unless firmware
  drives it.
- **No trace.** J4 is for its debug pins only; the trace pins (12, 14 to 20) are left open because probe-hs has
  no trace input.

## The Waffle project

| File | What it holds |
|---|---|
| `target-adapter.waffle` | the project manifest: open this in Waffle |
| `Schematic.wsch` | one A4 sheet: the 20-pin input and the five output headers |
| `Board layout.wpcb` | the board: 46 × 42 mm outline, JLCPCB 2-layer rules, every connector placed and routed, GND poured on both sides, silkscreen names |
| `libraries/` | a symbol and footprint for each connector, with manufacturer, part number and LCSC number |
| `docs/` | the two renders above |

Built the same way as probe-hs: through Waffle's own MCP server with the project open in Waffle, each step saved
with Waffle's editing commands and redrawn in the open window.

**Land patterns.** The box headers are drawn as on probe-hs: the 1.27 mm ones from Hong Cheng's drawing (0.74 ×
2.5 mm pads, rows 4.0 mm apart, 5.8 mm wide body, key slot on the pin-1 side), the 2.54 mm ones to the usual IDC
box header size (1.0 mm drills, 1.7 mm lands, 8.9 mm wide body). The JST SH follows JST's SH drawing, as KiCad's
library footprint does (0.6 × 1.55 mm contacts at 1.0 mm, two 1.2 × 1.8 mm fixing pads on GND), turned so the
cable enters from the board edge. The pin row comes from Waffle's header wizard.

**Placement.** J1 down the left edge with its key slot facing out, the two 1.27 mm headers in a column beside
it, the TI 14-pin in the middle, the JST at the top right corner with its opening on the edge, and the jumper row
down the right edge with each pin's name beside it.

**Routing.** Waffle's v2 autorouter routed all 30 connections on the two layers: 0.25 mm tracks, 0.3 mm for a few
short stubs, and 19 vias (0.6 mm, 0.3 mm drill). Both layers then got a GND pour. J5's fixing pad MP1 joins its GND
pin with a short track, and a board rule connects J5's pads straight to the pour, because thermal spokes didn't
fit around its 0.6 mm contacts. The router had left four vias inside the 1.27 mm headers' pads; each was moved
just outside its pad, so solder can't wick down it during assembly.

## Checks

From Waffle 0.8.6:

- **ERC:** passes, 0 errors, 0 warnings.
- **Library check** (every part): 0 errors, 0 warnings.
- **Board check** (ERC, DRC and DFM against the JLCPCB 2-layer preset): 0 errors, every connection routed. The
  warnings:
  - 7 places where tracks meet at 45°, which Waffle flags as possible acid traps.
  - 6 designators at 0.8 mm, under JLCPCB's 1 mm recommendation (the other silkscreen text is 1 mm).
  - 4 places where silkscreen runs over or near a via (J2's and J3's outlines, J3's name, J5's outline); the fab
    clips silkscreen off exposed copper.
  - 1 pin-to-pad warning on J5: the symbol's shell pin maps to both fixing pads, which Waffle's cross check
    doesn't read. I checked the board's pad nets: MP1 and MP2 on GND, 1 on SWCLK, 2 on GND, 3 on SWDIO.

## Next steps

- JLCPCB's gerbers, drill, BOM and placement files from Waffle, checked in a gerber viewer before ordering.

## Known limits

- Not built or tested.
- No RTCK, trace, or TI EMU pins, because probe-hs has none of them.
- No target power on J-Link's pin 19.

## License

CERN-OHL-P-2.0, like the rest of `hardware/`.
