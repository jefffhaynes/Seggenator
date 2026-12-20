//! RTT (SEGGER Real-Time Transfer) for every channel, recorded and queryable.
//!
//! - [`layout`]: the control block as it sits in target RAM.
//! - [`locate`]: finding the control block by address, ELF symbol or RAM scan.
//! - [`engine`]: [`Rtt`], which polls up channels and writes down channels. Its core is
//!   sans-IO, so a blocking [`MemoryAccess`](dbg_core::MemoryAccess) and an asynchronous
//!   engine that batches memory reads can both drive it.
//! - [`decode`]: per-channel decoders for text (levels, colours, SEGGER virtual
//!   terminals), defmt, COBS and CBOR.
//! - [`elf`]: the control block address, RAM regions and defmt tables from an ELF file.
//! - [`record`]: [`Record`], one entry on the timeline.

#![warn(missing_docs)]

pub mod decode;
pub mod elf;
pub mod engine;
mod error;
pub mod flat;
pub mod layout;
pub mod locate;
pub mod record;

pub use engine::Rtt;
pub use error::RttError;
pub use record::{Kind, Level, Record};
