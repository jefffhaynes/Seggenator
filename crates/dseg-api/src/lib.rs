//! The public API of the debug engine.
//!
//! Every client of the engine (the MCP server, the CLI, the app, editors and CI) uses this
//! API and only this API, so an agent can do anything a person can, and the reverse. It is
//! defined once here, as Rust types with JSON Schemas, and served on every transport.
//!
//! The rules it follows:
//!
//! - **Methods in namespaces.** `probe`, `session`, `chip`, `core`, `fault`, `breakpoint`,
//!   `watchpoint`, `mem`, `var`, `sym`, `flash`, `rtt`, `events`, `job`, `record`, `lease`,
//!   `confirm`.
//!   [`registry::METHODS`] lists them; [`schema::document`] describes them all.
//! - **Handles, not state.** Everything has a server-minted [`handle`] passed explicitly.
//! - **Symbols, not addresses.** Calls take `g_motor.state` or `pid.c:88`, and answers name
//!   functions and lines beside addresses.
//! - **Small answers.** Every answer has a one-line `summary`, the session's [`State`] and
//!   suggested `next` calls ([`Reply`]). Large data becomes a `dseg://` resource ([`uri`]).
//! - **Errors that say what to do next.** [`ApiError`] has a stable kind, a hint and
//!   suggested calls.
//! - **Safety tiers.** Each method has a [`Tier`]; irreversible calls wait for a person.
//!
//! [`Api`] is the trait every front end calls. [`Router`] builds one from typed handlers;
//! [`rpc`] serves one over JSON-RPC 2.0 and connects to one.

#![warn(missing_docs)]

pub mod api;
pub mod client;
pub mod error;
pub mod handle;
pub mod method;
pub mod methods;
pub mod registry;
pub mod reply;
#[cfg(feature = "rpc")]
pub mod rpc;
pub mod schema;
pub mod state;
pub mod tier;
pub mod uri;
pub mod values;

pub use api::{Api, ApiExt, BoxFuture, Call, CallMeta, Ctx, Router};
pub use client::{ClientInfo, ClientKind};
pub use error::{ApiError, ApiResult, ErrorKind};
pub use handle::{BreakpointHandle, ConfirmationHandle, JobHandle, ProbeHandle, SessionHandle};
pub use method::{Method, MethodInfo};
pub use reply::{Next, Reply, ResourceRef};
pub use state::{HaltReason, ImageStatus, Location, RunState, State};
pub use tier::Tier;
pub use values::{Addr, RegValue, Word};

/// Version of the API schema. Bumped on every change to a method, type or error kind:
/// minor for additions, major for anything a client could notice.
pub const API_VERSION: &str = "0.2.0";
