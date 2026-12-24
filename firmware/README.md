# Probe firmware

| Crate | What it is |
|---|---|
| [`probe-hs`](probe-hs/) | Application firmware for [probe-hs](../hardware/probe-hs/) (WCH CH32V305GBU6): USB high-speed CMSIS-DAP v2, the native wire protocol, SWO, a virtual COM port and target power |
| [`probe-hs-boot`](probe-hs-boot/) | Its USB DFU bootloader, so updates need no button and no debugger |

Both are being rewritten in C++ in [`probe`](probe/). The Rust crates stay, and stay the ones to use, until that can do
everything they do.

Each crate is its own Cargo workspace, because it builds for the probe's RISC-V MCU
(`riscv32imafc-unknown-none-elf`) rather than for the host. Frame encoding and decoding for the native protocol
come from [`dseg-proto`](../crates/dseg-proto), which is `no_std` and allocation-free so that the probe and the
host share one implementation.

Both crates build with stable Rust; `rust-toolchain.toml` in each installs the target:

```sh
cd firmware/probe-hs-boot && cargo build --release
cd firmware/probe-hs && cargo build --release
```

A new board has no bootloader, so the first images go in through its debug pads: with a WCH-LinkE, or from a
Raspberry Pi's GPIO pins with [`pi-funprog`](pi-funprog/).

Neither has run on hardware yet: the first boards haven't arrived. [`probe-hs/README.md`](probe-hs/README.md) has
the design, the measured flash and RAM use, and what writing this firmware found out about the board.
[`docs/probe-hs-bring-up.md`](../docs/probe-hs-bring-up.md) is the checklist for a new board, from first
programming to debugging a target through it.
