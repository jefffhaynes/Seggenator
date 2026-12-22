//! `events.*`: waiting for things to happen.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::handle::SessionHandle;
use crate::method::method;
use crate::reply::Reply;

/// A kind of event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// A core halted, for any reason.
    Halt,
    /// A core resumed.
    Resume,
    /// A fault exception or lockup.
    Fault,
    /// The target reset.
    Reset,
    /// An RTT line arrived.
    Rtt,
    /// A probe was plugged in.
    ProbeAttached,
    /// A probe was unplugged.
    ProbeDetached,
    /// Target power or VTREF changed, or the target stopped answering or answers again.
    Power,
    /// A job progressed or finished.
    Job,
    /// A session opened or closed.
    Session,
    /// Control of a core changed hands.
    Lease,
}

/// Something that happened.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Event {
    /// Sequence number, increasing. Pass as `after` to wait for the next one.
    pub seq: u64,
    /// Host time, in microseconds since the Unix epoch.
    pub time_us: u64,
    /// The session, for session events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// What happened.
    pub kind: EventKind,
    /// One plain sentence.
    pub summary: String,
    /// Kind-specific detail.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub detail: Value,
}

/// Wait for an event, such as a halt, fault, reset or probe plug, up to a timeout.
/// Request-only clients use this instead of polling. Returns the first event after `after`
/// that matches; with no `after`, the first new one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EventsWait {
    /// Only events of this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Only these kinds. Left empty, any kind except rtt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<EventKind>,
    /// Return events after this sequence number, including ones already past.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    /// How long to wait, in milliseconds, up to 600000.
    #[serde(default = "ten_seconds")]
    pub timeout_ms: u32,
}

fn ten_seconds() -> u32 {
    10_000
}

/// The event, or a timeout.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Waited {
    /// The event, when one came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<Event>,
    /// Whether the timeout passed first.
    pub timed_out: bool,
    /// Sequence number of the newest event, to pass as `after` next time.
    pub latest: u64,
}

method!(EventsWait => "events.wait", Observe, Reply<Waited>, "Wait for a halt, fault, reset or other event.", idempotent = true);
