//! Engine errors, each with a stable code and a hint about what to do next.

use crate::types::{CoreId, GuardedRange, ProbeId, SessionId};

/// Errors from the engine.
///
/// [`code`](Error::code) is a stable `snake_case` identifier for programs; the `Display`
/// text says what happened; [`hint`](Error::hint) says what to try next.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// No probe with this id is connected.
    #[error("no probe with id `{0}` is connected")]
    ProbeNotFound(ProbeId),
    /// The probe is already open in another session.
    #[error("probe `{probe}` is already open in session {session}")]
    ProbeBusy {
        /// The probe.
        probe: ProbeId,
        /// The session that has it.
        session: SessionId,
    },
    /// The session was closed.
    #[error("the session is closed")]
    SessionClosed,
    /// The probe stopped answering.
    #[error("the probe stopped answering: {0}")]
    ProbeLost(String),
    /// No debug port answered.
    #[error("no target answered: {0}")]
    NoTarget(String),
    /// The target has no power.
    #[error("the target reference voltage is {millivolts} mV, so the target is unpowered")]
    TargetNotPowered {
        /// Measured voltage.
        millivolts: u16,
    },
    /// The target has no core with this id.
    #[error("the target has no core {0}")]
    CoreNotFound(CoreId),
    /// The operation needs the core halted.
    #[error("core {0} is running; this needs it halted")]
    NotHalted(CoreId),
    /// A memory access faulted on the target's bus.
    #[error("the target's bus faulted accessing {len} bytes at {address:#010x}")]
    MemoryFault {
        /// First address of the access.
        address: u64,
        /// Its length.
        len: u64,
    },
    /// A write would touch an irreversible range.
    #[error("refused: the write touches {} at {:#010x}. {}", range.what, range.start, range.consequence)]
    Guarded {
        /// The range.
        range: GuardedRange,
    },
    /// Every hardware comparator of this kind is in use.
    #[error("all {total} hardware {what} comparators of core {core} are in use")]
    NoFreeComparator {
        /// The core.
        core: CoreId,
        /// `breakpoint` or `watchpoint`.
        what: &'static str,
        /// How many there are.
        total: u8,
    },
    /// The target or probe cannot do this.
    #[error("not supported: {0}")]
    Unsupported(String),
    /// An argument was out of range or malformed.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    /// Waiting for a condition timed out.
    #[error("timed out waiting for {0}")]
    Timeout(String),
    /// A firmware image could not be read.
    #[error("image: {0}")]
    Image(String),
    /// Programming flash failed.
    #[error("flash: {0}")]
    Flash(String),
    /// USB access failed: listing devices, or opening or claiming a probe.
    #[error("USB: {0}")]
    Usb(String),
    /// A lower-level error from the chip layer.
    #[error(transparent)]
    Core(dseg_core::Error),
}

impl Error {
    /// Stable identifier, such as `probe_busy`.
    pub fn code(&self) -> &'static str {
        match self {
            Error::ProbeNotFound(_) => "probe_not_found",
            Error::ProbeBusy { .. } => "probe_busy",
            Error::SessionClosed => "session_closed",
            Error::ProbeLost(_) => "probe_lost",
            Error::NoTarget(_) => "no_target",
            Error::TargetNotPowered { .. } => "target_not_powered",
            Error::CoreNotFound(_) => "core_not_found",
            Error::NotHalted(_) => "not_halted",
            Error::MemoryFault { .. } => "memory_fault",
            Error::Guarded { .. } => "guarded",
            Error::NoFreeComparator { .. } => "no_free_comparator",
            Error::Unsupported(_) => "unsupported",
            Error::InvalidArgument(_) => "invalid_argument",
            Error::Timeout(_) => "timeout",
            Error::Image(_) => "image",
            Error::Flash(_) => "flash",
            Error::Usb(_) => "usb",
            Error::Core(_) => "internal",
        }
    }

    /// What to try next, in plain words.
    pub fn hint(&self) -> Option<String> {
        Some(match self {
            Error::ProbeNotFound(_) => {
                "List probes to see the ids of those connected; check the USB cable.".into()
            }
            Error::ProbeBusy { session, .. } => {
                format!("Use session {session}, which already has the probe open, or close it first.")
            }
            Error::SessionClosed => "Open a new session.".into(),
            Error::ProbeLost(_) => {
                "Check the USB connection, then open a new session.".into()
            }
            Error::NoTarget(_) => "Check that the target is powered, that SWDIO, SWCLK and GND are connected (TMS, TCK, TDI, TDO and GND for JTAG), and try a lower clock or connecting under reset. For a RISC-V chip, open the session with chip `riscv`.".into(),
            Error::TargetNotPowered { .. } => {
                "Power the target, or enable target power on the probe if it has that.".into()
            }
            Error::CoreNotFound(_) => "Read the target info for the list of cores.".into(),
            Error::NotHalted(core) => format!("Halt core {core} first."),
            Error::MemoryFault { .. } => "The address may be unmapped, or belong to a peripheral whose clock or power is off. Check the memory map.".into(),
            Error::Guarded { range } => format!(
                "Ask a person to confirm: \"{}\". Only then retry with the guarded write.",
                range.consequence
            ),
            Error::NoFreeComparator { what, .. } => {
                format!("Clear a {what} first, or use fewer at once.")
            }
            Error::Usb(_) => "Check that the probe is plugged in and not open in another program, and that this user may open it (udev rules on Linux, the WinUSB driver on Windows).".into(),
            Error::Timeout(_) => "The target may be running with interrupts masked, held in reset, or in a deep sleep state; try halting or resetting it.".into(),
            Error::Unsupported(_)
            | Error::InvalidArgument(_)
            | Error::Image(_)
            | Error::Flash(_)
            | Error::Core(_) => return None,
        })
    }
}

impl From<dseg_core::Error> for Error {
    fn from(e: dseg_core::Error) -> Self {
        match e {
            dseg_core::Error::Transport(m) => Error::ProbeLost(m),
            dseg_core::Error::Usb(m) => Error::Usb(m),
            dseg_core::Error::Flash(m) => Error::Flash(m),
            dseg_core::Error::NoTarget(m) => Error::NoTarget(m.into()),
            dseg_core::Error::Unsupported(m) => Error::Unsupported(m.into()),
            dseg_core::Error::InvalidArgument(m) => Error::InvalidArgument(m.into()),
            dseg_core::Error::Timeout(m) => Error::Timeout(m.into()),
            other => Error::Core(other),
        }
    }
}

/// Result type of the engine.
pub type Result<T> = std::result::Result<T, Error>;
