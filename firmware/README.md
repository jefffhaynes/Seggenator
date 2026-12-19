# Probe firmware

The firmware for the debug probe will live here.

It will drive the SWD/JTAG and SWO pins, measure and switch target power, and serve the
host-to-probe wire protocol over USB. Frame encoding and decoding come from
[`dbg-proto`](../crates/dbg-proto), which is `no_std` and allocation-free so that the
probe and the host share one implementation.

The host workspace already installs the `thumbv7em-none-eabihf` and
`thumbv8m.main-none-eabihf` targets, and `dbg-proto` builds for both.
