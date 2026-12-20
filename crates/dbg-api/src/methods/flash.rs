//! `flash.*`: programming the target.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handle::{JobHandle, SessionHandle};
use crate::method::method;
use crate::reply::Reply;

use super::job::{JobState, Progress};
use super::session::ImageInfo;

/// Program a firmware ELF into flash, verify it, and start it. Runs as a job: the call
/// waits up to `wait_ms` and returns the result if it finished, or the job handle and its
/// progress if not (then call job.wait). Calling again with the same idempotency key
/// returns the same job instead of flashing twice. The image also becomes the session's
/// image for symbols.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FlashProgram {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Path of the ELF. Left out, the session's image from session.open or
    /// session.load_image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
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
    /// The image programmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageInfo>,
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

method!(FlashProgram => "flash.program", Write, Reply<FlashOutcome>, "Program, verify and start a firmware ELF.");
