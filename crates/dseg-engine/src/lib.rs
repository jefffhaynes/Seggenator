//! The debug engine.
//!
//! The engine owns every probe of a process and serves any number of clients through
//! shared sessions. It sits on the chip layer in `dseg-core` and is what an API layer, an
//! MCP server, a CLI or an RTT viewer build on.
//!
//! # Shape
//!
//! - [`Engine`] lists probes and opens [`Session`]s. One per process.
//! - A [`Session`] is an attachment to one target through one probe. It is a cheap
//!   `Clone` handle with `async` methods; all clones share one worker thread that owns the
//!   probe, so calls from many clients interleave safely. Sessions stay open until
//!   [`Session::close`].
//! - Identifiers are minted by the engine: [`ProbeId`] (stable, from the probe's serial
//!   number), [`SessionId`] and [`CoreId`]. An API layer formats them as it likes.
//! - [`Session::state`] is a cached snapshot of every core (run state, halt reason, PC),
//!   cheap enough to attach to every answer.
//! - [`Event`]s (halts, resumes, resets, lost probes) go out on a broadcast channel from
//!   [`Engine::subscribe`]; [`Session::wait_for_halt`] and [`Session::wait_for`] wait for
//!   conditions with a timeout instead of polling.
//! - Writes to irreversible ranges (option bytes, debug locks) are refused with
//!   [`Error::Guarded`] unless the caller uses [`Session::write_memory_guarded`], whatever
//!   path the write took.
//! - Every [`Error`] has a stable [`code`](Error::code) and a [`hint`](Error::hint) that
//!   says what to try next.
//!
//! The engine needs a Tokio runtime only for [`Session::wait_for`] and
//! [`Session::wait_for_halt`], which use its timer; everything else works on any executor.
//!
//! # Example
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> dseg_engine::Result<()> {
//! use dseg_engine::{CoreId, Engine, EngineConfig, HaltReason, SessionOptions};
//! use dseg_engine::sim::SimTarget;
//!
//! let engine = Engine::new(EngineConfig { usb: false, ..Default::default() });
//! let simulator = engine.add_simulator(SimTarget::free_running());
//! let session = engine.open(&simulator.id, SessionOptions::default()).await?;
//!
//! let core = CoreId(0);
//! session.set_breakpoint(core, 0x0000_0400).await?;
//! // The simulated firmware reaches the breakpoint.
//! simulator.sim.lock().execute_to(0x0000_0400);
//! let state = session.wait_for_halt(core, std::time::Duration::from_secs(1)).await?;
//! assert_eq!(state.halt_reason, Some(HaltReason::Breakpoint { address: 0x400 }));
//! session.close();
//! # Ok(())
//! # }
//! ```

#![warn(missing_docs)]

mod blocking;
mod contact;
mod context;
mod engine;
mod error;
mod image;
mod riscv;
mod session;
mod types;
#[cfg(feature = "usb")]
mod usb;
mod worker;

pub use blocking::BlockingMemory;
pub use dseg_core::recording::Recording;
/// CMSIS-Pack reading, for looking chips up the way [`SessionOptions::packs`] does.
pub use dseg_pack as packs;
pub use engine::{
    BUILT_IN_FAMILIES, Engine, EngineConfig, RiscvSimulator, SessionOptions, Simulator,
    built_in_family, is_riscv,
};
pub use error::{Error, Result};
pub use image::FlashImage;
pub use session::Session;
pub use types::*;

/// The simulator, for tests and for developing clients without hardware.
pub mod sim {
    pub use dseg_core::sim::{
        Nrf52Sim, Rp2040Sim, RunMode, SharedSim, SimChip, SimFlash, SimTarget, SimWdt, Stm32F4Sim,
        XipState,
    };

    /// The RISC-V simulator: a Debug Module and its harts, for
    /// [`Engine::add_riscv_simulator`](crate::Engine::add_riscv_simulator).
    pub mod riscv {
        pub use dseg_core::sim::riscv::{SharedModule, SimDebugModule, SimHart};
    }
}
