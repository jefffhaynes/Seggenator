//! Engine and symbol types to the public API's types.

use dseg_api::error::{ApiError, ErrorKind};
use dseg_api::reply::Next;
use dseg_api::state::{HaltReason, RunState};
use dseg_api::values::Addr;
use dseg_engine as engine;
use serde_json::json;

/// An engine error as the public API reports it, with what to do next.
pub(crate) fn engine_error(e: engine::Error) -> ApiError {
    let hint = e.hint();
    let message = e.to_string();
    let kind = match &e {
        engine::Error::ProbeNotFound(_) => ErrorKind::ProbeNotFound,
        engine::Error::ProbeBusy { .. } => ErrorKind::ProbeBusy,
        engine::Error::SessionClosed => ErrorKind::NotFound,
        engine::Error::ProbeLost(_) | engine::Error::Usb(_) => ErrorKind::ProbeDisconnected,
        engine::Error::NoTarget(_) => ErrorKind::TargetNotResponding,
        engine::Error::TargetNotPowered { .. } => ErrorKind::TargetUnpowered,
        engine::Error::CoreNotFound(_) => ErrorKind::InvalidParams,
        engine::Error::NotHalted(_) => ErrorKind::NotHalted,
        engine::Error::MemoryFault { .. } => ErrorKind::OutOfRange,
        engine::Error::Guarded { .. } => ErrorKind::PolicyDenied,
        engine::Error::NoFreeComparator { .. } => ErrorKind::Busy,
        engine::Error::Unsupported(_) => ErrorKind::Unsupported,
        engine::Error::InvalidArgument(_) => ErrorKind::InvalidParams,
        engine::Error::Timeout(_) => ErrorKind::Timeout,
        engine::Error::Image(_) => ErrorKind::InvalidParams,
        engine::Error::Flash(_) => ErrorKind::TargetNotResponding,
        engine::Error::Core(c) => core_error_kind(c),
        _ => ErrorKind::Internal,
    };
    let mut error = ApiError::new(kind, message);
    if let Some(hint) = hint {
        error = error.hint(hint);
    }
    match e {
        engine::Error::NotHalted(core) => error.next(Next::new(
            "core.halt",
            json!({"core": core.0}),
            "Halt the core, then repeat the call.",
        )),
        engine::Error::ProbeNotFound(_) | engine::Error::ProbeLost(_) | engine::Error::Usb(_) => {
            error.next(Next::new(
                "probe.list",
                json!({}),
                "See which probes are connected.",
            ))
        }
        engine::Error::NoFreeComparator { .. } => error.next(Next::new(
            "breakpoint.list",
            json!({}),
            "See the breakpoints that hold the comparators.",
        )),
        _ => error,
    }
}

/// The kind of a chip-layer error. Most say something about the probe, the target or the
/// request, not about the server, so few of them are `internal`: callers read that kind as
/// a bug in the server that retrying or changing the call cannot fix.
fn core_error_kind(e: &dseg_core::Error) -> ErrorKind {
    use dseg_core::Error as E;
    match e {
        E::Transport(_) | E::Protocol(_) | E::ProbeStatus(_) | E::UnexpectedResponse { .. } => {
            ErrorKind::Transport
        }
        E::Usb(_) => ErrorKind::ProbeDisconnected,
        E::Ack { .. } | E::NoTarget(_) | E::Target(_) => ErrorKind::TargetNotResponding,
        E::Flash(_) | E::FlashAlgorithm { .. } => ErrorKind::TargetNotResponding,
        E::Timeout(_) => ErrorKind::Timeout,
        E::Unaligned { .. } | E::InvalidArgument(_) => ErrorKind::InvalidParams,
        E::AddressOutOfRange(_) | E::MemoryFault { .. } => ErrorKind::OutOfRange,
        E::Unsupported(_) => ErrorKind::Unsupported,
    }
}

/// A symbol error as the public API reports it.
pub(crate) fn sym_error(e: dseg_sym::Error) -> ApiError {
    let message = e.to_string();
    match e {
        dseg_sym::Error::Io(_) => ApiError::invalid_params(message)
            .hint("The server reads the file, so give a path it can open, preferably absolute."),
        dseg_sym::Error::Format(_) => ApiError::invalid_params(message)
            .hint("Give the firmware's ELF file (with debug information), not a .bin or .hex."),
        dseg_sym::Error::NotFound(_) => ApiError::new(ErrorKind::SymbolNotFound, message)
            .hint("sym.lookup finds names by pattern, such as \"motor_*\"."),
        dseg_sym::Error::Syntax(_) | dseg_sym::Error::Type(_) => ApiError::invalid_params(message),
        dseg_sym::Error::Unavailable(_) => ApiError::new(ErrorKind::OutOfRange, message).hint(
            "Optimized-out values may be visible in another frame or at another line; building with -Og keeps more of them.",
        ),
        dseg_sym::Error::Memory(_) => ApiError::new(ErrorKind::OutOfRange, message),
    }
}

/// The run state of a core as the API reports it.
pub(crate) fn run_state(run: engine::RunState, attached: bool) -> RunState {
    if !attached {
        return RunState::Detached;
    }
    match run {
        engine::RunState::Running => RunState::Running,
        engine::RunState::Halted => RunState::Halted,
        engine::RunState::Sleeping => RunState::Sleeping,
        engine::RunState::LockedUp => RunState::LockedUp,
        engine::RunState::InReset => RunState::InReset,
        engine::RunState::Unreachable => RunState::Detached,
        _ => RunState::Unknown,
    }
}

/// A fault kind's exception name.
pub(crate) fn fault_name(fault: engine::FaultKind) -> &'static str {
    match fault {
        engine::FaultKind::HardFault => "HardFault",
        engine::FaultKind::MemManage => "MemManage",
        engine::FaultKind::BusFault => "BusFault",
        engine::FaultKind::UsageFault => "UsageFault",
        engine::FaultKind::SecureFault => "SecureFault",
    }
}

/// A halt reason; `breakpoint` names the server's breakpoint at an address, if any.
pub(crate) fn halt_reason(
    reason: &engine::HaltReason,
    breakpoint: impl Fn(u64) -> Option<dseg_api::handle::BreakpointHandle>,
) -> HaltReason {
    match reason {
        engine::HaltReason::Request => HaltReason::Request,
        engine::HaltReason::Step => HaltReason::Step,
        engine::HaltReason::Breakpoint { address } => HaltReason::Breakpoint {
            breakpoint: breakpoint(*address),
            address: Addr(*address),
        },
        engine::HaltReason::Watchpoint { address } => HaltReason::Watchpoint {
            address: address.map(Addr),
        },
        engine::HaltReason::Fault { fault } => HaltReason::Fault {
            exception: fault_name(*fault).into(),
        },
        engine::HaltReason::Lockup => HaltReason::Lockup,
        engine::HaltReason::ResetCatch => HaltReason::ResetCatch,
        engine::HaltReason::External => HaltReason::External,
        _ => HaltReason::Unknown,
    }
}

/// A memory kind's name.
pub(crate) fn memory_kind(kind: engine::MemoryKind) -> &'static str {
    match kind {
        engine::MemoryKind::Ram => "ram",
        engine::MemoryKind::Flash => "flash",
        engine::MemoryKind::Rom => "rom",
        engine::MemoryKind::Peripheral => "peripheral",
    }
}

/// Lower-case hex of bytes.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Bytes from hex, ignoring spaces, underscores and a `0x` prefix.
pub(crate) fn unhex(text: &str) -> Result<Vec<u8>, ApiError> {
    let clean: String = text
        .trim()
        .trim_start_matches("0x")
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_')
        .collect();
    if !clean.len().is_multiple_of(2) {
        return Err(ApiError::invalid_params(
            "hex needs two digits per byte, such as \"01ff\"",
        ));
    }
    (0..clean.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&clean[i..i + 2], 16)
                .map_err(|_| ApiError::invalid_params(format!("`{}` is not hex", &clean[i..i + 2])))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chip_layer_errors_are_not_reported_as_server_bugs() {
        let e = engine_error(engine::Error::Core(dseg_core::Error::AddressOutOfRange(
            0xffff_fff0,
        )));
        assert_eq!(e.kind, ErrorKind::OutOfRange);
        let e = engine_error(engine::Error::Core(dseg_core::Error::Unaligned {
            address: 1,
            align: 4,
        }));
        assert_eq!(e.kind, ErrorKind::InvalidParams);
        let e = engine_error(engine::Error::Core(dseg_core::Error::Timeout("a halt")));
        assert_eq!(e.kind, ErrorKind::Timeout);
        assert!(e.retryable);
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(unhex("0x01 ff_10").unwrap(), vec![1, 0xff, 0x10]);
        assert_eq!(hex(&[1, 0xff]), "01ff");
        assert!(unhex("abc").is_err());
        assert!(unhex("zz").is_err());
    }
}
