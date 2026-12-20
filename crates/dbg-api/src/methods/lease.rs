//! `lease.*`: who controls a session's cores.
//!
//! One client at a time controls a session: the first control call takes the lease if it
//! is free. Others can still observe. A person can always take control from an agent.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::client::ClientKind;
use crate::handle::SessionHandle;
use crate::method::method;
use crate::reply::Reply;

/// Who controls a session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LeaseInfo {
    /// The session.
    pub session: SessionHandle,
    /// The client holding control, such as "claude-code (agent)", if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
    /// The holder's kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_kind: Option<ClientKind>,
    /// Whether the caller holds it.
    pub yours: bool,
    /// Seconds since the holder's last control call ended. Absent while one of its calls
    /// is still running, such as a long core.run_until: the holder is busy, not idle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_s: Option<f64>,
}

/// See who controls a session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LeaseStatus {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
}

method!(LeaseStatus => "lease.status", Observe, Reply<LeaseInfo>, "See who controls a session.", idempotent = true);

/// Give up control of a session so another client can take it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LeaseRelease {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
}

method!(LeaseRelease => "lease.release", Observe, Reply<LeaseInfo>, "Give up control of a session.", idempotent = true);

/// Take control of a session from whoever holds it. A person can take it from anyone; an
/// agent or app can take it only from another agent or app that has been idle for 30
/// seconds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LeaseTake {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
}

method!(LeaseTake => "lease.take", Control, Reply<LeaseInfo>, "Take control of a session.", idempotent = true);
