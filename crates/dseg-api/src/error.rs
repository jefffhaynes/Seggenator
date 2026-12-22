//! Errors that say what to do next.
//!
//! Every failure carries a stable [`ErrorKind`], a plain sentence saying what happened, and
//! a hint saying what the caller can do about it. "VTREF reads 0.02 V, so the target is
//! unpowered" rather than "DAP error 0x04". Where a follow-up call would help, the error
//! names it in `next`, the same way successful answers do.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::reply::Next;

/// The kind of an error. Stable: callers may branch on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorKind {
    /// The request is not valid JSON-RPC.
    InvalidRequest,
    /// No method has this name.
    MethodNotFound,
    /// The parameters do not match the method's schema.
    InvalidParams,
    /// A handle names nothing that exists now: a closed session, a finished job.
    NotFound,
    /// No probe matches, or no probe is plugged in.
    ProbeNotFound,
    /// Another program has the probe open.
    ProbeBusy,
    /// The probe was unplugged or stopped answering.
    ProbeDisconnected,
    /// The target has no power: VTREF is near zero.
    TargetUnpowered,
    /// The target does not answer on SWD or JTAG.
    TargetNotResponding,
    /// The target's debug access is locked, for example by readout protection.
    TargetLocked,
    /// The core must be halted for this call.
    NotHalted,
    /// Another client holds control of this core.
    LeaseHeld,
    /// A person must confirm this call before it runs.
    ConfirmationRequired,
    /// The project's policy does not allow this call for this client.
    PolicyDenied,
    /// The condition was not met within the timeout.
    Timeout,
    /// The probe, target or server cannot do this.
    Unsupported,
    /// No symbol, file, line or expression matches.
    SymbolNotFound,
    /// The call needs a firmware image (ELF) and the session has none.
    NoImage,
    /// The firmware image does not match what is in the target's flash.
    ImageMismatch,
    /// The address is outside the target's memory map or cannot be accessed.
    OutOfRange,
    /// The answer would be larger than allowed.
    TooLarge,
    /// The target or session is busy with another operation, such as flashing.
    Busy,
    /// Talking to the probe failed.
    Transport,
    /// A bug in the server.
    Internal,
}

impl ErrorKind {
    /// Every kind, in declaration order.
    pub const ALL: &'static [ErrorKind] = &[
        ErrorKind::InvalidRequest,
        ErrorKind::MethodNotFound,
        ErrorKind::InvalidParams,
        ErrorKind::NotFound,
        ErrorKind::ProbeNotFound,
        ErrorKind::ProbeBusy,
        ErrorKind::ProbeDisconnected,
        ErrorKind::TargetUnpowered,
        ErrorKind::TargetNotResponding,
        ErrorKind::TargetLocked,
        ErrorKind::NotHalted,
        ErrorKind::LeaseHeld,
        ErrorKind::ConfirmationRequired,
        ErrorKind::PolicyDenied,
        ErrorKind::Timeout,
        ErrorKind::Unsupported,
        ErrorKind::SymbolNotFound,
        ErrorKind::NoImage,
        ErrorKind::ImageMismatch,
        ErrorKind::OutOfRange,
        ErrorKind::TooLarge,
        ErrorKind::Busy,
        ErrorKind::Transport,
        ErrorKind::Internal,
    ];

    /// The JSON-RPC error code. Protocol errors use the codes JSON-RPC 2.0 reserves;
    /// application errors use 1000 and up, grouped by subject.
    pub fn code(self) -> i64 {
        match self {
            ErrorKind::InvalidRequest => -32600,
            ErrorKind::MethodNotFound => -32601,
            ErrorKind::InvalidParams => -32602,
            ErrorKind::Internal => -32603,
            ErrorKind::NotFound => 1000,
            ErrorKind::ProbeNotFound => 1100,
            ErrorKind::ProbeBusy => 1101,
            ErrorKind::ProbeDisconnected => 1102,
            ErrorKind::Transport => 1103,
            ErrorKind::TargetUnpowered => 1200,
            ErrorKind::TargetNotResponding => 1201,
            ErrorKind::TargetLocked => 1202,
            ErrorKind::NotHalted => 1300,
            ErrorKind::Busy => 1301,
            ErrorKind::Timeout => 1302,
            ErrorKind::LeaseHeld => 1400,
            ErrorKind::ConfirmationRequired => 1401,
            ErrorKind::PolicyDenied => 1402,
            ErrorKind::Unsupported => 1500,
            ErrorKind::SymbolNotFound => 1600,
            ErrorKind::NoImage => 1601,
            ErrorKind::ImageMismatch => 1602,
            ErrorKind::OutOfRange => 1700,
            ErrorKind::TooLarge => 1701,
        }
    }

    /// The kind for a JSON-RPC error code, if it is one of ours.
    pub fn from_code(code: i64) -> Option<ErrorKind> {
        ErrorKind::ALL.iter().copied().find(|k| k.code() == code)
    }

    /// Whether repeating the same call later may succeed without changing anything.
    pub fn retryable(self) -> bool {
        matches!(
            self,
            ErrorKind::ProbeBusy
                | ErrorKind::Timeout
                | ErrorKind::Busy
                | ErrorKind::LeaseHeld
                | ErrorKind::Transport
                | ErrorKind::TargetNotResponding
        )
    }

    /// The kind's name as it appears on the wire.
    pub fn as_str(self) -> &'static str {
        // Kept in step with the serde names by the `names_match_serde` test.
        match self {
            ErrorKind::InvalidRequest => "invalid_request",
            ErrorKind::MethodNotFound => "method_not_found",
            ErrorKind::InvalidParams => "invalid_params",
            ErrorKind::NotFound => "not_found",
            ErrorKind::ProbeNotFound => "probe_not_found",
            ErrorKind::ProbeBusy => "probe_busy",
            ErrorKind::ProbeDisconnected => "probe_disconnected",
            ErrorKind::TargetUnpowered => "target_unpowered",
            ErrorKind::TargetNotResponding => "target_not_responding",
            ErrorKind::TargetLocked => "target_locked",
            ErrorKind::NotHalted => "not_halted",
            ErrorKind::LeaseHeld => "lease_held",
            ErrorKind::ConfirmationRequired => "confirmation_required",
            ErrorKind::PolicyDenied => "policy_denied",
            ErrorKind::Timeout => "timeout",
            ErrorKind::Unsupported => "unsupported",
            ErrorKind::SymbolNotFound => "symbol_not_found",
            ErrorKind::NoImage => "no_image",
            ErrorKind::ImageMismatch => "image_mismatch",
            ErrorKind::OutOfRange => "out_of_range",
            ErrorKind::TooLarge => "too_large",
            ErrorKind::Busy => "busy",
            ErrorKind::Transport => "transport",
            ErrorKind::Internal => "internal",
        }
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An API error: what happened, and what to do next.
///
/// On JSON-RPC this travels as `{"code", "message", "data": {"kind", "hint", "next",
/// "retryable", "details"}}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApiError {
    /// Stable kind; branch on this.
    pub kind: ErrorKind,
    /// One or two plain sentences saying what happened, with the numbers that matter.
    pub message: String,
    /// What the caller can do about it, in plain words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Calls that would likely help, most useful first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next: Vec<Next>,
    /// Whether the same call may succeed if repeated later unchanged.
    pub retryable: bool,
    /// Kind-specific data, such as the confirmation to ask a person for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl ApiError {
    /// An error of `kind` with `message`.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        ApiError {
            kind,
            message: message.into(),
            hint: None,
            next: Vec::new(),
            retryable: kind.retryable(),
            details: None,
        }
    }

    /// Adds a hint saying what to do next.
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Adds a suggested follow-up call.
    pub fn next(mut self, next: Next) -> Self {
        self.next.push(next);
        self
    }

    /// Adds kind-specific details.
    pub fn details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    /// `invalid_params` with `message`.
    pub fn invalid_params(message: impl Into<String>) -> Self {
        ApiError::new(ErrorKind::InvalidParams, message)
    }

    /// `not_found` with `message`.
    pub fn not_found(message: impl Into<String>) -> Self {
        ApiError::new(ErrorKind::NotFound, message)
    }

    /// `unsupported` with `message`.
    pub fn unsupported(message: impl Into<String>) -> Self {
        ApiError::new(ErrorKind::Unsupported, message)
    }

    /// `internal` with `message`.
    pub fn internal(message: impl Into<String>) -> Self {
        ApiError::new(ErrorKind::Internal, message)
            .hint("This is a bug in the debug server. The session journal (record.query) shows the calls that led to it.")
    }

    /// The JSON-RPC error object for this error.
    pub fn to_rpc(&self) -> RpcErrorObject {
        RpcErrorObject {
            code: self.kind.code(),
            message: self.message.clone(),
            data: Some(serde_json::json!({
                "kind": self.kind,
                "hint": self.hint,
                "next": self.next,
                "retryable": self.retryable,
                "details": self.details,
            })),
        }
    }

    /// Rebuilds an error from a JSON-RPC error object, keeping what the server sent.
    pub fn from_rpc(object: RpcErrorObject) -> Self {
        let data = object.data.unwrap_or(Value::Null);
        let kind = data
            .get("kind")
            .and_then(|k| serde_json::from_value(k.clone()).ok())
            .or_else(|| ErrorKind::from_code(object.code))
            .unwrap_or(ErrorKind::Internal);
        ApiError {
            kind,
            message: object.message,
            hint: data.get("hint").and_then(Value::as_str).map(str::to_owned),
            next: data
                .get("next")
                .and_then(|n| serde_json::from_value(n.clone()).ok())
                .unwrap_or_default(),
            retryable: data
                .get("retryable")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| kind.retryable()),
            details: data.get("details").filter(|d| !d.is_null()).cloned(),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)?;
        if let Some(hint) = &self.hint {
            write!(f, " {hint}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ApiError {}

impl From<crate::handle::HandleError> for ApiError {
    fn from(e: crate::handle::HandleError) -> Self {
        ApiError::invalid_params(e.to_string())
    }
}

/// A JSON-RPC 2.0 error object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RpcErrorObject {
    /// Error code.
    pub code: i64,
    /// Short description.
    pub message: String,
    /// Structured data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Result type of API calls.
pub type ApiResult<T> = Result<T, ApiError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_serde() {
        for kind in ErrorKind::ALL {
            assert_eq!(
                serde_json::to_value(kind).unwrap(),
                Value::String(kind.as_str().to_owned())
            );
        }
    }

    #[test]
    fn codes_are_unique_and_round_trip() {
        for kind in ErrorKind::ALL {
            assert_eq!(ErrorKind::from_code(kind.code()), Some(*kind));
        }
    }

    #[test]
    fn errors_round_trip_through_json_rpc() {
        let e = ApiError::new(ErrorKind::TargetUnpowered, "VTREF reads 0.02 V.")
            .hint("Power the target board, or call power.set to let the probe power it.")
            .next(Next::new(
                "probe.list",
                serde_json::json!({}),
                "check VTREF again",
            ));
        let back = ApiError::from_rpc(e.to_rpc());
        assert_eq!(back, e);
    }
}
