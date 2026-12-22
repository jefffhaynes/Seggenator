//! Host debug core.
//!
//! The layers, from the wire up:
//!
//! - [`probe`]: the [`Probe`] trait, the operations every debug probe provides, and
//!   [`ProtocolProbe`], which implements them over the `dseg-proto` wire protocol on any
//!   [`Transport`].
//! - [`cmsis_dap`]: [`CmsisDap`](cmsis_dap::CmsisDap), the [`Probe`] for standard
//!   CMSIS-DAP probes, over any [`DapTransport`](cmsis_dap::DapTransport); `usb_dap`
//!   (feature `usb`) carries it on CMSIS-DAP v2 USB bulk endpoints.
//! - [`stlink`]: [`StLink`](stlink::StLink), the [`Probe`] for ST-LINK/V2 and V3 probes
//!   (including those on ST evaluation boards), over any
//!   [`StLinkTransport`](stlink::StLinkTransport); `usb_stlink` (feature `usb`) carries
//!   it on the probe's USB bulk endpoints.
//! - [`jlink`]: [`JLink`](jlink::JLink), the [`Probe`] for SEGGER J-Links, over any
//!   [`JLinkTransport`](jlink::JLinkTransport); `usb_jlink` (feature `usb`) carries it on
//!   the probe's USB bulk endpoints.
//! - [`swd`]: SWD at the bit level, for probes such as the J-Link that clock raw cycles
//!   instead of running transfers in firmware, with a wire-level SW-DP for tests.
//! - [`recording`]: records CMSIS-DAP traffic to a text log and replays it, so a session
//!   on a real board becomes a test that runs without it.
//! - [`jtag`]: IEEE 1149.1 JTAG on the host: the TAP state machine, instruction and data
//!   scans built on a probe's raw JTAG cycles ([`Probe::jtag_sequence`]), and discovery
//!   of the devices on a scan chain. Other architectures' debug transports build on it.
//! - [`riscv`]: RISC-V external debug: the Debug Module Interface over a JTAG DTM or
//!   memory-mapped registers, and run control, registers, memory and triggers of the
//!   harts behind a Debug Module.
//! - [`adi`]: the Arm Debug Interface. [`DebugPort`](adi::DebugPort) handles the SWD
//!   connect sequence, debug-port registers, power-up and `SELECT` banking for ADIv5 and
//!   ADIv6; [`MemAp`](adi::MemAp) gives memory access through a MEM-AP.
//! - [`memory`]: the [`MemoryAccess`] trait used by everything above the ADI layer.
//! - [`cortex_m`]: halt, resume, step, reset and core-register access for Cortex-M cores.
//! - [`target`]: an attached target: [`Target::attach`](target::Target::attach) connects,
//!   finds the cores and identifies the chip using [`chips`].
//! - [`chips`]: chip families (STM32F4, nRF52, RP2040): identification, memory maps,
//!   irreversible ranges and flash drivers.
//! - [`flash`]: programs images into flash through a chip's driver, keeping the bytes of
//!   touched sectors outside the image; also runs CMSIS-Pack style flash algorithms.
//! - [`discovery`] (feature `usb`): finds debug probes and other USB devices.
//! - [`sim`]: a simulated target behind the [`Probe`] trait, for tests and for
//!   developing tools without hardware, with models of the supported chips.

#![warn(missing_docs)]

pub mod adi;
pub mod chips;
pub mod cmsis_dap;
pub mod cortex_m;
#[cfg(feature = "usb")]
pub mod discovery;
mod error;
pub mod flash;
pub mod jlink;
pub mod jtag;
pub mod memory;
pub mod probe;
pub mod recording;
pub mod riscv;
pub mod sim;
pub mod stlink;
pub mod swd;
pub mod target;
#[cfg(feature = "usb")]
pub mod usb_dap;
#[cfg(feature = "usb")]
pub mod usb_jlink;
#[cfg(feature = "usb")]
pub mod usb_stlink;

pub use dseg_proto as proto;
pub use error::{Error, Result};
pub use memory::MemoryAccess;
pub use probe::{Probe, ProbeDetails, ProtocolProbe, Transport};
