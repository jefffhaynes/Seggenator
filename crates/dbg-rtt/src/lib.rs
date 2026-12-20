//! RTT (SEGGER Real-Time Transfer) for every channel, recorded and queryable.
//!
//! - [`layout`]: the control block as it sits in target RAM.
//! - [`locate`]: finding the control block by address, ELF symbol or RAM scan.
//! - [`rtt`]: [`Rtt`], which polls up channels and writes down channels. Its core is
//!   sans-IO, so a blocking [`MemoryAccess`](dbg_core::MemoryAccess) and an asynchronous
//!   engine that batches memory reads can both drive it.
//! - [`decode`]: per-channel decoders for text (levels, colours, SEGGER virtual
//!   terminals), defmt, COBS and CBOR.
//! - [`elf`]: the control block address, RAM regions and defmt tables from an ELF file.
//! - [`record`]: [`Record`], one entry on the timeline.
//! - [`log`]: [`RttLog`], the shared log every reader uses, and recordings on disk.
//! - [`query`]: the query language shared by the CLI, the app and agents.
//! - [`summary`]: rates, changes and new messages, for agents.
//! - [`plot`]: numbers pulled out of logs, as charts, sparklines and CSV.
//! - [`session`]: [`RttSession`], which keeps RTT attached across resets, decodes every
//!   channel into the log and runs triggers.
//! - [`telnet`]: a server compatible with J-Link's RTT telnet port.
//! - [`sim`]: simulated firmware that talks RTT, for tests and demos.

#![warn(missing_docs)]

pub mod clock;
pub mod decode;
pub mod elf;
pub mod rtt;
mod error;
pub mod flat;
pub mod layout;
pub mod locate;
pub mod log;
pub mod plot;
pub mod query;
pub mod record;
pub mod session;
pub mod sim;
pub mod summary;
pub mod telnet;

pub use log::{Limits, RttLog};
pub use query::Query;
pub use rtt::Rtt;
pub use session::{RttSession, SessionConfig};
pub use error::RttError;
pub use record::{Kind, Level, Record};
