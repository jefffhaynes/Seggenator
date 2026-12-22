use dseg_proto::{Ack, Status};

/// Errors from the debug core.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The transport to the probe failed.
    #[error("probe transport: {0}")]
    Transport(String),
    /// A frame could not be encoded or decoded.
    #[error("wire protocol: {0}")]
    Protocol(#[from] dseg_proto::Error),
    /// The probe refused or failed a request.
    #[error("probe reported {0:?}")]
    ProbeStatus(Status),
    /// The probe answered with a frame that does not belong to the request.
    #[error("probe answered {what}")]
    UnexpectedResponse {
        /// What was wrong with the answer.
        what: &'static str,
    },
    /// A debug-port or access-port transfer was not acknowledged with OK.
    #[error("transfer {completed} of {requested} got {ack:?}")]
    Ack {
        /// Acknowledge of the failing transfer.
        ack: Ack,
        /// Transfers that completed before it.
        completed: usize,
        /// Transfers in the batch.
        requested: usize,
    },
    /// The target did not reach a state in time.
    #[error("timed out waiting for {0}")]
    Timeout(&'static str),
    /// The access is not aligned to its size.
    #[error("address {address:#x} is not aligned to {align} bytes")]
    Unaligned {
        /// Address of the access.
        address: u64,
        /// Required alignment.
        align: u32,
    },
    /// The address cannot be reached through this path.
    #[error("address {0:#x} is out of range")]
    AddressOutOfRange(u64),
    /// A memory access faulted: nothing answers at the address, or the bus or the core
    /// refused the access.
    #[error("memory access at {address:#x} faulted: {reason}")]
    MemoryFault {
        /// An address in the access that faulted.
        address: u64,
        /// What went wrong, as the target reported it.
        reason: String,
    },
    /// An argument is outside the range the operation accepts.
    #[error("invalid argument: {0}")]
    InvalidArgument(&'static str),
    /// A flash algorithm function returned a non-zero result.
    #[error("flash algorithm {function} returned {code:#x}")]
    FlashAlgorithm {
        /// Name of the algorithm function.
        function: &'static str,
        /// The value it returned in R0.
        code: u32,
    },
    /// USB enumeration failed.
    #[error("USB: {0}")]
    Usb(String),
    /// The probe, target or memory path does not support the operation.
    #[error("not supported: {0}")]
    Unsupported(&'static str),
    /// No debug port answered: nothing is connected, the target is unpowered, or the wiring
    /// or clock is wrong.
    #[error("no debug port answered ({0})")]
    NoTarget(&'static str),
    /// The target or probe replied with something that contradicts the protocol.
    #[error("target: {0}")]
    Target(String),
    /// Programming flash failed.
    #[error("flash: {0}")]
    Flash(String),
}

/// Result type of the debug core.
pub type Result<T> = std::result::Result<T, Error>;
