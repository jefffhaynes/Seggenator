# Probe firmware

| | What it is |
|---|---|
| [`probe`](probe/) | The firmware of [probe-hs](../hardware/probe-hs/) (WCH CH32V305GBU6), in C++: a high-speed USB probe with CMSIS-DAP v2, dseg's own protocol, trace, a serial port and target power, and the bootloader that updates it |
| [`pi-funprog`](pi-funprog/) | Programs a new board through its test pads from a Raspberry Pi's GPIO pins |

A new board has no bootloader, so the first images go in through its test pads, with `pi-funprog` or a WCH-LinkE.
[`docs/probe-hs-bring-up.md`](../docs/probe-hs-bring-up.md) is the checklist for a new board, from first programming to
debugging a target through it. The first boards haven't arrived yet, so none of this has run on hardware.
