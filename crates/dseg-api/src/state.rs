//! The state block carried on every answer about a session.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handle::{BreakpointHandle, SessionHandle};
use crate::values::Addr;

/// Where a session's target is now. Small by design: a few hundred bytes at most.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct State {
    /// The session this describes.
    pub session: SessionHandle,
    /// Run state of the session's main core (core 0).
    pub run: RunState,
    /// Where the core is stopped, as function and source line. Present while halted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pc: Option<Location>,
    /// Why the core last halted. Present while halted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub halt_reason: Option<HaltReason>,
    /// Target reference voltage in volts, as the probe last measured it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vtref_v: Option<f32>,
    /// Whether the session's firmware image matches what is in flash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageStatus>,
    /// Who controls the core, when it is not the caller. Control calls from the caller
    /// fail with lease_held until that client releases it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controlled_by: Option<String>,
    /// The other cores of a multi-core target. Absent on single-core targets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_cores: Vec<CoreState>,
}

impl State {
    /// A state with only the session and run state set.
    pub fn new(session: SessionHandle, run: RunState) -> Self {
        State {
            session,
            run,
            pc: None,
            halt_reason: None,
            vtref_v: None,
            image: None,
            controlled_by: None,
            other_cores: Vec::new(),
        }
    }
}

/// Run state of one core.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    /// Executing code.
    Running,
    /// Halted in debug state; registers and memory can be read and written.
    Halted,
    /// Sleeping (WFI or WFE); wakes on an interrupt.
    Sleeping,
    /// Locked up after an unrecoverable fault. Only a reset recovers it.
    LockedUp,
    /// Held in reset.
    InReset,
    /// The probe lost contact with the target. If the target only lost power, the session
    /// goes on by itself once it answers again.
    Detached,
    /// Not known yet.
    Unknown,
}

impl fmt::Display for RunState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RunState::Running => "running",
            RunState::Halted => "halted",
            RunState::Sleeping => "sleeping",
            RunState::LockedUp => "locked up",
            RunState::InReset => "held in reset",
            RunState::Detached => "detached",
            RunState::Unknown => "in an unknown state",
        })
    }
}

/// Why a core halted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HaltReason {
    /// A debugger asked it to halt.
    Request,
    /// It reached a breakpoint.
    Breakpoint {
        /// The breakpoint, if it is one this server set.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        breakpoint: Option<BreakpointHandle>,
        /// The breakpoint's address.
        address: Addr,
    },
    /// It finished a single step.
    Step,
    /// It took a fault exception and the debugger caught it. See fault.diagnose.
    Fault {
        /// The exception, such as "HardFault" or "UsageFault".
        exception: String,
    },
    /// It locked up after a fault inside a fault handler.
    Lockup,
    /// It halted at the reset vector because a reset catch was set.
    ResetCatch,
    /// A watchpoint (data breakpoint) matched.
    Watchpoint {
        /// The watched address, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        address: Option<Addr>,
    },
    /// An external debug request, such as another core's cross trigger.
    External,
    /// core.run_until halted it because an RTT line matched one of its conditions.
    RttMatch {
        /// Index of the condition in `until`.
        condition: u32,
        /// The matching line's sequence number, for rtt.read or rtt.query.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
    },
    /// core.run_until halted it because a variable met one of its conditions.
    Condition {
        /// Index of the condition in `until`.
        condition: u32,
        /// The variable or expression that met it.
        expression: String,
    },
    /// core.run_until halted it when its timeout passed with no condition met.
    Timeout,
    /// It halted for a reason the core does not report.
    Unknown,
}

impl fmt::Display for HaltReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HaltReason::Request => f.write_str("halt request"),
            HaltReason::Breakpoint {
                breakpoint: Some(b),
                ..
            } => write!(f, "breakpoint {b}"),
            HaltReason::Breakpoint { address, .. } => write!(f, "breakpoint at {address}"),
            HaltReason::Step => f.write_str("step"),
            HaltReason::Fault { exception } => write!(f, "{exception}"),
            HaltReason::Lockup => f.write_str("lockup"),
            HaltReason::ResetCatch => f.write_str("reset catch"),
            HaltReason::Watchpoint { .. } => f.write_str("watchpoint"),
            HaltReason::External => f.write_str("external debug request"),
            HaltReason::RttMatch { condition, .. } => {
                write!(f, "RTT line matched (until[{condition}])")
            }
            HaltReason::Condition {
                condition,
                expression,
            } => write!(f, "{expression} met until[{condition}]"),
            HaltReason::Timeout => f.write_str("run_until timeout"),
            HaltReason::Unknown => f.write_str("unknown reason"),
        }
    }
}

/// A code location: an address, and the function and source line it belongs to when the
/// session has a firmware image with debug information.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Location {
    /// The address.
    pub address: Addr,
    /// The function containing it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    /// Source file, as recorded in the debug information (often just the file name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Source line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

impl Location {
    /// A location with only an address.
    pub fn address(address: impl Into<Addr>) -> Self {
        Location {
            address: address.into(),
            function: None,
            file: None,
            line: None,
        }
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.function, &self.file, self.line) {
            (Some(func), Some(file), Some(line)) => write!(f, "{func} at {file}:{line}"),
            (Some(func), _, _) => write!(f, "{func} ({})", self.address),
            (None, Some(file), Some(line)) => write!(f, "{file}:{line} ({})", self.address),
            _ => write!(f, "{}", self.address),
        }
    }
}

/// Whether the session's firmware image matches the target's flash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageStatus {
    /// The image's loadable sections match flash: symbols and lines can be trusted.
    Matches,
    /// Flash holds different code. Symbols and lines may be wrong until the image is
    /// flashed or the right image is loaded.
    Differs,
    /// Not compared yet.
    Unchecked,
    /// The session has no image, so answers carry addresses without names.
    None,
}

/// State of a core other than core 0.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CoreState {
    /// Core index within the session.
    pub core: u8,
    /// Its run state.
    pub run: RunState,
    /// Where it is stopped, while halted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pc: Option<Location>,
}
