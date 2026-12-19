# Probe hardware

The open hardware designs for the debug probe live here as native Waffle EDA projects: the main probe board
first, then adapter boards for other target connectors.

| Board | What it is |
|---|---|
| [`probe-lite/`](probe-lite/) | a low-cost USB-C probe: CH32X035 MCU, SWD/JTAG/SWO for 1.2 to 5.5 V targets, about $1.10 in parts at 1,000 |
| [`probe-hs/`](probe-hs/) | the next tier, aimed at J-Link BASE/PLUS: CH32V305 MCU with 480 Mbit/s USB-C, SPI-driven SWD/JTAG, SWO, VCOM, 1.2 to 5.5 V targets, about $2.14 in parts at 1,000 |

Each board is a Waffle project folder: open its `.waffle` file in Waffle. Waffle's working files (`.waffle/`
caches, backups and journals, open-file locks) and generated output (`*-outputs/`) are not committed, nor is
fabrication output (gerbers, drill files, assembly files): `fab/` and `gerbers/` folders under `hardware/` are
ignored.

## License

The hardware designs in this folder are licensed under the CERN Open Hardware Licence
Version 2 - Permissive (CERN-OHL-P-2.0); see [LICENSE](LICENSE). The software in the rest
of the repository is licensed MIT OR Apache-2.0.
