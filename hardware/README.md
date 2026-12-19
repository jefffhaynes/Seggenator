# Probe hardware

The open hardware designs for the debug probe will live here as KiCad 10 projects: the
main probe board first, then adapter boards for other target connectors.

The boards will be generated with the KiCad Python tools kept in the separate KiCadTools
repository (schematic generation, placement, routing, 3D models and fabrication output).
Those tools are not copied into this repository; only the resulting KiCad projects are
kept here.

Fabrication output (gerbers, drill files, assembly files) is generated from the KiCad
sources and is not committed; `fab/` and `gerbers/` folders under `hardware/` are
ignored.

## License

The hardware designs in this folder are licensed under the CERN Open Hardware Licence
Version 2 - Permissive (CERN-OHL-P-2.0); see [LICENSE](LICENSE). The software in the rest
of the repository is licensed MIT OR Apache-2.0.
