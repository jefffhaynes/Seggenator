use crate::layout::Direction;

/// Errors from RTT. Each message says what was wrong and, where it can, what to try next.
#[derive(Debug, thiserror::Error)]
pub enum RttError {
    /// Target memory could not be read or written.
    #[error("target memory access failed: {0}")]
    Memory(#[from] dseg_core::Error),

    /// No control block was found in the memory that was searched.
    #[error(
        "no RTT control block found in {searched}. Check that the firmware calls \
         SEGGER_RTT_Init (or prints through RTT) and is running, or pass the ELF file so the \
         address comes from the _SEGGER_RTT symbol"
    )]
    NotFound {
        /// The regions that were searched.
        searched: String,
    },

    /// The control block's memory does not hold the "SEGGER RTT" ID.
    #[error(
        "the RTT control block at {address:#010x} has no \"SEGGER RTT\" ID: the firmware has \
         not run SEGGER_RTT_Init yet, is held in reset, or was just reset"
    )]
    NotInitialized {
        /// Address of the control block.
        address: u64,
    },

    /// The control block holds values a working firmware never writes.
    #[error(
        "the RTT control block at {address:#010x} is invalid: {what}. The target may have \
         reset or overwritten RAM"
    )]
    Invalid {
        /// Address of the control block.
        address: u64,
        /// What was wrong.
        what: String,
    },

    /// The control block now describes different channels from the ones attached to.
    #[error(
        "the RTT control block at {address:#010x} changed ({what}); the firmware was probably \
         reflashed, so RTT has to attach again"
    )]
    LayoutChanged {
        /// Address of the control block.
        address: u64,
        /// What changed.
        what: String,
    },

    /// The channel index is past the end of the control block.
    #[error("there is no {direction} channel {channel}: the target has {available}")]
    NoSuchChannel {
        /// Direction of the channel.
        direction: Direction,
        /// Index asked for.
        channel: usize,
        /// Number of channels in that direction.
        available: usize,
    },

    /// The firmware has not given the channel a buffer.
    #[error("{direction} channel {channel} has no buffer; the firmware has not configured it")]
    Unconfigured {
        /// Direction of the channel.
        direction: Direction,
        /// Index of the channel.
        channel: usize,
    },

    /// Bytes handed back for a poll do not match what the poll asked for.
    #[error("poll data mismatch: {0}")]
    PollMismatch(String),

    /// The ELF file could not be used.
    #[error("{0}")]
    Elf(String),
}

impl RttError {
    /// Whether attaching again later might succeed: the control block is missing,
    /// uninitialised, corrupt or moved, as happens around a reset or a reflash.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            RttError::NotFound { .. }
                | RttError::NotInitialized { .. }
                | RttError::Invalid { .. }
                | RttError::LayoutChanged { .. }
        )
    }
}
