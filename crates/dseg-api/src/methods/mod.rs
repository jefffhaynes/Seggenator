//! Every method's parameters and result, by namespace.
//!
//! Parameter types reject unknown fields, so a misspelt name fails with an error that lists
//! the valid ones instead of being silently ignored. Most methods that act on a session
//! take an optional `session`: it may be left out while exactly one session is open.

pub mod api;
pub mod breakpoint;
pub mod chip;
pub mod confirm;
pub mod core;
pub mod events;
pub mod fault;
pub mod flash;
pub mod job;
pub mod lease;
pub mod mem;
pub mod probe;
pub mod record;
pub mod resource;
pub mod rtt;
pub mod server;
pub mod session;
pub mod sym;
pub mod var;
pub mod watchpoint;

pub(crate) fn is_false(b: &bool) -> bool {
    !*b
}

pub(crate) fn yes() -> bool {
    true
}
