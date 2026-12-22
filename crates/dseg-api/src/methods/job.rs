//! `job.*`: long operations such as flashing.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ApiError;
use crate::handle::{JobHandle, SessionHandle};
use crate::method::method;
use crate::reply::Reply;

/// A job's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    /// Still running.
    Running,
    /// Finished; `result` holds the answer.
    Done,
    /// Failed; `error` says why.
    Failed,
    /// Cancelled by job.cancel.
    Cancelled,
}

/// How far a running job has got.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Progress {
    /// Fraction done, 0 to 1.
    pub fraction: f32,
    /// Stage, such as "erasing", "programming" or "verifying".
    pub stage: String,
    /// Detail, such as "sector 3 of 12".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// A job.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JobInfo {
    /// The job.
    pub job: JobHandle,
    /// What it does, as the method that started it, such as "flash.program".
    pub kind: String,
    /// The session it works on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Its state.
    pub job_state: JobState,
    /// Progress, while running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
    /// The answer of the method that started it, once done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Why it failed, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    /// Milliseconds since it started.
    pub elapsed_ms: u64,
}

/// Get a job's state and progress without waiting.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobStatus {
    /// The job.
    pub job: JobHandle,
}

method!(JobStatus => "job.status", Observe, Reply<JobInfo>, "A job's state and progress.", idempotent = true);

/// Wait for a job to finish, up to a timeout, and return its outcome or progress.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobWait {
    /// The job.
    pub job: JobHandle,
    /// How long to wait, in milliseconds, up to 600000.
    #[serde(default = "one_minute")]
    pub timeout_ms: u32,
}

fn one_minute() -> u32 {
    60_000
}

method!(JobWait => "job.wait", Observe, Reply<JobInfo>, "Wait for a job to finish.", idempotent = true);

/// Cancel a running job. Flashing stops after the current sector, leaving flash partly
/// programmed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobCancel {
    /// The job.
    pub job: JobHandle,
}

method!(JobCancel => "job.cancel", Control, Reply<JobInfo>, "Cancel a running job.", idempotent = true);
