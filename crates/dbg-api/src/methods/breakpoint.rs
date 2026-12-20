//! `breakpoint.*`: code breakpoints.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handle::{BreakpointHandle, SessionHandle};
use crate::method::method;
use crate::reply::Reply;
use crate::state::Location;

/// Set a breakpoint by function, file and line, or address. Uses a hardware comparator;
/// chip.info says how many there are. For a one-off stop, core.run_until with a
/// breakpoint condition is simpler: it removes the breakpoint afterwards.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BreakpointSet {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Where: "motor_ctrl.c:212", "pid_update", or "0x08000412".
    pub location: String,
    /// Only stop when this expression is true, such as "count > 10" or "ctrl->ki == 0".
    /// The core halts briefly at each hit to check it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// Only stop on this hit and later ones, counting from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_count: Option<u32>,
}

/// A breakpoint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BreakpointInfo {
    /// Handle, for breakpoint.clear.
    pub breakpoint: BreakpointHandle,
    /// Where it is, resolved.
    pub location: Location,
    /// What was asked for, such as "motor_ctrl.c:212".
    pub requested: String,
    /// Its condition, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// Its hit count, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_count: Option<u32>,
    /// Times hit so far.
    pub hits: u32,
}

method!(BreakpointSet => "breakpoint.set", Control, Reply<BreakpointInfo>, "Set a breakpoint by function, file:line or address.");

/// Clear breakpoints: one by handle, those at a location, or all of them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BreakpointClear {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// The breakpoint to clear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakpoint: Option<BreakpointHandle>,
    /// Clear breakpoints at this location instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// Clear every breakpoint.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub all: bool,
}

/// Breakpoints cleared.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Cleared {
    /// The breakpoints removed.
    pub cleared: Vec<BreakpointHandle>,
}

method!(BreakpointClear => "breakpoint.clear", Control, Reply<Cleared>, "Clear one, some or all breakpoints.", idempotent = true);

/// List breakpoints and the free hardware comparators.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BreakpointList {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
}

/// Breakpoints.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Breakpoints {
    /// The breakpoints.
    pub breakpoints: Vec<BreakpointInfo>,
    /// Hardware comparators on the core.
    pub hardware_slots: u8,
    /// Comparators free.
    pub free_slots: u8,
}

method!(BreakpointList => "breakpoint.list", Observe, Reply<Breakpoints>, "List breakpoints and free comparators.", idempotent = true);
