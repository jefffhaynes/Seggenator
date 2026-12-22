//! RTT (SEGGER Real-Time Transfer) for every channel, recorded and queryable.
//!
//! - [`layout`]: the control block as it sits in target RAM.
//! - [`locate`]: finding the control block by address, ELF symbol or RAM scan.
//! - [`rtt`]: [`Rtt`], which polls up channels and writes down channels. Its core is
//!   sans-IO, so a blocking [`MemoryAccess`](dseg_core::MemoryAccess) and an asynchronous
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
//! - [`service`]: [`RttService`](service::RttService), RTT polling on its own thread for
//!   servers and user interfaces.
//! - [`engine`] (feature `engine`): RTT on a `dseg-engine` session.
//!
//! # Example
//!
//! A session polls target memory, decodes every channel into the shared log, and keeps
//! going across resets. Here the target is simulated firmware writing simulated RAM; on
//! hardware, [`engine::start`] runs the same session on a `dseg-engine` session.
//!
//! ```
//! use dseg_rtt::flat::FlatMemory;
//! use dseg_rtt::locate::Locate;
//! use dseg_rtt::sim::{self, DemoFirmware, Scenario};
//! use dseg_rtt::{Kind, Limits, Query, RttLog, RttSession, SessionConfig};
//!
//! let mut ram = FlatMemory::new(u64::from(sim::RAM_START), sim::RAM_SIZE as usize);
//! let mut firmware = DemoFirmware::new(Scenario::Steady, 1);
//! firmware.run_until(&mut ram, 1_000);
//!
//! // Search RAM for the control block, then read whatever the firmware has written.
//! let config = SessionConfig::new(Locate::Scan(vec![sim::ram()]));
//! let mut rtt = RttSession::new(config, RttLog::new());
//! rtt.poll(&mut ram);
//! firmware.run_until(&mut ram, 300_000);
//! rtt.poll(&mut ram);
//!
//! let log = rtt.log();
//! let telemetry = log.query(&Query::parse("ch:1 kind:cbor").unwrap(), Limits::default());
//! assert!(telemetry.total > 0);
//! let first = &telemetry.records[0];
//! assert_eq!(first.kind, Kind::Cbor);
//! assert!(first.value.as_ref().unwrap().get("rpm").is_some());
//! ```

#![warn(missing_docs)]

pub mod clock;
pub mod decode;
pub mod elf;
#[cfg(feature = "engine")]
pub mod engine;
mod error;
pub mod flat;
pub mod layout;
pub mod locate;
pub mod log;
pub mod plot;
pub mod query;
pub mod record;
pub mod rtt;
pub mod service;
pub mod session;
pub mod sim;
pub mod summary;
pub mod telnet;

pub use error::RttError;
pub use log::{Limits, RttLog};
pub use query::Query;
pub use record::{Kind, Level, Record};
pub use rtt::Rtt;
pub use session::{RttSession, SessionConfig};
