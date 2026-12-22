//! `flash.*`: programming the target.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handle::{JobHandle, SessionHandle};
use crate::method::method;
use crate::reply::Reply;
use crate::values::Addr;

use super::job::{JobState, Progress};
use super::session::ImageInfo;

/// Program firmware into flash, verify it, and start it: an ELF, an Intel HEX file, or a
/// raw binary with `base_address`. Runs as a job: the call waits up to `wait_ms` and
/// returns the result if it finished, or the job handle and its progress if not (then call
/// job.wait). Calling again with the same idempotency key returns the same job instead of
/// flashing twice. An ELF also becomes the session's image for symbols; other formats
/// leave the session's image as it is. Before anything is erased, the chip is reset and
/// halted on its first instruction, so no firmware runs while flash changes. On the
/// RP2040, whose reset leaves DMA and the watchdog running, those are stopped too, and a
/// running nRF52 watchdog, which cannot be stopped, is kept reloaded. A chip that a reset
/// would lock out (the STM32N6) is halted instead, and left halted afterwards. On a chip
/// with no flash driver (such as the STM32N6, which has no internal flash), an image that
/// lies entirely in RAM is loaded there instead and started from its vector table
/// without a reset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FlashProgram {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Path of the file to flash: an ELF, an Intel HEX file, or a raw binary. Left out,
    /// the session's image from session.open or session.load_image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Where a raw binary goes, such as "0x08000000". Only for raw binaries: ELF and
    /// Intel HEX files carry their own addresses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_address: Option<Addr>,
    /// Read flash back and compare.
    #[serde(default = "super::yes")]
    pub verify: bool,
    /// What to do after programming.
    #[serde(default)]
    pub then: AfterFlash,
    /// How long to wait for the job before answering, in milliseconds, up to 600000.
    #[serde(default = "two_minutes")]
    pub wait_ms: u32,
}

fn two_minutes() -> u32 {
    120_000
}

impl Default for FlashProgram {
    fn default() -> Self {
        FlashProgram {
            session: None,
            image: None,
            base_address: None,
            verify: true,
            then: AfterFlash::default(),
            wait_ms: two_minutes(),
        }
    }
}

/// What flash.program does after programming.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AfterFlash {
    /// Reset and run.
    #[default]
    Run,
    /// Reset and halt at the reset vector.
    ResetHalt,
    /// Reset and run until main, then halt.
    RunToMain,
    /// Leave the core halted where the flash loader left it.
    Halt,
}

/// A flash job's outcome, or its progress if it is still running.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FlashOutcome {
    /// The job.
    pub job: JobHandle,
    /// Its state. "running" means wait_ms passed first; call job.wait.
    pub job_state: JobState,
    /// Progress, while running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
    /// The image programmed, when it was an ELF.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageInfo>,
    /// The file programmed, when it was an Intel HEX file or a raw binary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// What flash.erase erased: "all" or a range such as "0x08004000..0x08008000".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erased: Option<String>,
    /// Bytes programmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// Sectors erased.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sectors_erased: Option<u32>,
    /// Whether verification passed (absent when not verified).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
    /// Time taken, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

method!(FlashProgram => "flash.program", Write, Reply<FlashOutcome>, "Program, verify and start firmware: ELF, Intel HEX or raw binary.");

/// Erase flash without programming anything: the chip's whole main flash, or a range of
/// bytes. In the sectors a range touches, bytes outside it are kept. Runs as a job, like
/// flash.program, and resets the chip first as it does. The cores stay halted
/// afterwards, since the firmware may be gone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FlashErase {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Erase all of the chip's main flash. Give this, or `address` and `length`.
    #[serde(default)]
    pub all: bool,
    /// Start of the range to erase, such as "0x08004000".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<Addr>,
    /// Bytes to erase from `address`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u32>,
    /// How long to wait for the job before answering, in milliseconds, up to 600000.
    #[serde(default = "two_minutes")]
    pub wait_ms: u32,
}

impl Default for FlashErase {
    fn default() -> Self {
        FlashErase {
            session: None,
            all: false,
            address: None,
            length: None,
            wait_ms: two_minutes(),
        }
    }
}

method!(FlashErase => "flash.erase", Write, Reply<FlashOutcome>, "Erase the whole flash, or a range of it, without programming.");
