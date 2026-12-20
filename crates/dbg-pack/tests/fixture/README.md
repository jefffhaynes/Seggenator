# Test fixtures

`Keil.STM32F4xx_DFP/` is a cut-down copy of Arm Keil's STM32F4 device family pack, from
[Open-CMSIS-Pack/STM32F4xx_DFP](https://github.com/Open-CMSIS-Pack/STM32F4xx_DFP) at
commit `1fe3d3a914c37ea66b535d92537c10542a19c713`:

- `Keil.STM32F4xx_DFP.pdsc` keeps the family header and the STM32F407VG and STM32F407VE
  devices of the pack's description, unchanged apart from the cuts.
- `CMSIS/Flash/STM32F4xx_1024.FLM` is the pack's flash algorithm for STM32F4 parts with
  1 MiB of flash, byte for byte. It is ARMv6-M code, so the simulator's interpreter runs
  it against its STM32F4 flash controller model: the tests program flash with the
  vendor's own algorithm. `STM32F4xx_512.FLM`, which the STM32F407VE needs, is left out
  on purpose, to test a pack with a missing file.

The pack's CMSIS add-ons, the flash algorithm included, are licensed under the Apache
License 2.0 (`Keil.STM32F4xx_DFP/LICENSE-Apache-2.0`).
