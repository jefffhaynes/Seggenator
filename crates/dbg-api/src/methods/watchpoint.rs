//! `watchpoint.*`: data watchpoints.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handle::SessionHandle;
use crate::method::method;
use crate::reply::Reply;
use crate::values::Addr;

/// Set a data watchpoint: the core halts when the firmware reads or writes the watched
/// bytes, which finds whatever corrupts a variable. Give an address and length, or the
/// name of a global or static variable. Uses one of the core's data watchpoint
/// comparators; chip.info says how many there are. On ARMv6-M and ARMv7-M cores the length
/// is a power of two and the address is aligned to it; on ARMv8-M cores the length is 1, 2
/// or 4. The core halts just after the access, with the halt reason "watchpoint".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WatchpointSet {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// First byte to watch. Give this or `symbol`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<Addr>,
    /// A global or static variable to watch, by name, such as "g_motor". Needs the
    /// session's firmware image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Bytes to watch. Defaults to the variable's size, or 4 for an address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u32>,
    /// Which accesses halt the core.
    #[serde(default)]
    pub access: WatchAccess,
}

/// Which accesses a watchpoint catches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WatchAccess {
    /// Writes.
    #[default]
    Write,
    /// Reads.
    Read,
    /// Reads and writes.
    ReadWrite,
}

/// A data watchpoint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WatchpointInfo {
    /// First watched byte. watchpoint.clear takes it.
    pub address: Addr,
    /// Bytes watched.
    pub length: u32,
    /// Which accesses it catches.
    pub access: WatchAccess,
    /// The variable at the address, such as "g_motor" or "g_motor+4", when the session
    /// has a firmware image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
}

method!(WatchpointSet => "watchpoint.set", Control, Reply<WatchpointInfo>, "Halt when memory is read or written: a data watchpoint.", idempotent = true);

/// Clear watchpoints: the one at an address, or all of them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WatchpointClear {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// The address of the watchpoint to clear, as watchpoint.set or watchpoint.list gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<Addr>,
    /// Clear every watchpoint.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub all: bool,
}

/// Watchpoints cleared.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WatchpointsCleared {
    /// Addresses of the watchpoints removed.
    pub cleared: Vec<Addr>,
}

method!(WatchpointClear => "watchpoint.clear", Control, Reply<WatchpointsCleared>, "Clear one or all data watchpoints.", idempotent = true);

/// List data watchpoints and the free comparators.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WatchpointList {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
}

/// Watchpoints.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Watchpoints {
    /// The watchpoints.
    pub watchpoints: Vec<WatchpointInfo>,
    /// Data watchpoint comparators on the core.
    pub hardware_slots: u8,
    /// Comparators free.
    pub free_slots: u8,
}

method!(WatchpointList => "watchpoint.list", Observe, Reply<Watchpoints>, "List data watchpoints and free comparators.", idempotent = true);
