//! Host debug core.
//!
//! The layers, from the wire up:
//!
//! - [`probe`]: the [`Probe`] trait, the operations every debug probe provides, and
//!   [`ProtocolProbe`], which implements them over the `dbg-proto` wire protocol on any
//!   [`Transport`].
//! - [`adi`]: the Arm Debug Interface. [`DebugPort`](adi::DebugPort) handles the SWD
//!   connect sequence, debug-port registers, power-up and `SELECT` banking for ADIv5 and
//!   ADIv6; [`MemAp`](adi::MemAp) gives memory access through a MEM-AP.
//! - [`memory`]: the [`MemoryAccess`] trait used by everything above the ADI layer.
//! - [`cortex_m`]: halt, resume, step, reset and core-register access for Cortex-M cores.
//! - [`target`]: an attached target: [`Target::attach`](target::Target::attach) connects,
//!   finds the cores and identifies the chip using [`chips`].
//! - [`flash`]: runs flash algorithms (CMSIS-Pack calling convention) on the target.
//! - [`discovery`] (feature `usb`): finds debug probes and other USB devices.
//! - [`sim`]: a simulated target behind the [`Probe`] trait, for tests and for
//!   developing tools without hardware.

#![warn(missing_docs)]

pub mod adi;
pub mod chips;
pub mod cortex_m;
#[cfg(feature = "usb")]
pub mod discovery;
mod error;
pub mod flash;
pub mod memory;
pub mod probe;
pub mod sim;
pub mod target;

pub use dbg_proto as proto;
pub use error::{Error, Result};
pub use memory::MemoryAccess;
pub use probe::{Probe, ProtocolProbe, Transport};
