//! Long-running work, such as flash programming, as jobs that clients can watch, wait
//! for and cancel.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dseg_api::error::ApiError;
use dseg_api::handle::{JobHandle, SessionHandle};
use dseg_api::methods::job::{JobInfo, JobState, Progress};
use serde_json::Value;
use tokio::sync::watch;

/// A job's changing part.
#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    pub state: JobState,
    pub progress: Option<Progress>,
    pub result: Option<Value>,
    pub error: Option<ApiError>,
}

pub(crate) struct Job {
    pub handle: JobHandle,
    pub kind: String,
    pub session: Option<SessionHandle>,
    started: Instant,
    finished: Mutex<Option<Instant>>,
    snapshot: watch::Sender<Snapshot>,
    task: Mutex<Option<tokio::task::AbortHandle>>,
}

impl Job {
    pub fn info(&self) -> JobInfo {
        let s = self.snapshot.borrow().clone();
        let end = self
            .finished
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .unwrap_or_else(Instant::now);
        JobInfo {
            job: self.handle,
            kind: self.kind.clone(),
            session: self.session,
            job_state: s.state,
            progress: s.progress,
            result: s.result,
            error: s.error,
            elapsed_ms: end.duration_since(self.started).as_millis() as u64,
        }
    }

    pub fn progress(&self, progress: Progress) {
        self.snapshot.send_modify(|s| {
            if s.state == JobState::Running {
                s.progress = Some(progress);
            }
        });
    }

    /// Records the outcome, unless the job already ended (it was cancelled).
    pub fn finish(&self, outcome: Result<Value, ApiError>) -> bool {
        let mut changed = false;
        self.snapshot.send_modify(|s| {
            if s.state != JobState::Running {
                return;
            }
            changed = true;
            match outcome {
                Ok(v) => {
                    s.state = JobState::Done;
                    s.result = Some(v);
                }
                Err(e) => {
                    s.state = JobState::Failed;
                    s.error = Some(e);
                }
            }
        });
        if changed {
            *self.finished.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
        }
        changed
    }

    /// Stops the job's task, if it is still running.
    pub fn cancel(&self) -> bool {
        let mut changed = false;
        self.snapshot.send_modify(|s| {
            if s.state == JobState::Running {
                s.state = JobState::Cancelled;
                changed = true;
            }
        });
        if changed {
            *self.finished.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
            if let Some(task) = self.task.lock().unwrap_or_else(|p| p.into_inner()).take() {
                task.abort();
            }
        }
        changed
    }

    /// Waits until the job ends or `timeout` passes, and returns its state then.
    pub async fn wait(&self, timeout: Duration) -> JobInfo {
        let mut rx = self.snapshot.subscribe();
        let _ = tokio::time::timeout(timeout, rx.wait_for(|s| s.state != JobState::Running)).await;
        self.info()
    }
}

pub(crate) struct Jobs {
    jobs: Mutex<BTreeMap<u32, Arc<Job>>>,
    next: Mutex<u32>,
}

impl Jobs {
    pub fn new() -> Self {
        Self {
            jobs: Mutex::new(BTreeMap::new()),
            next: Mutex::new(1),
        }
    }

    /// Registers a job; start its work with [`Jobs::run`].
    pub fn create(&self, kind: &str, session: Option<SessionHandle>) -> Arc<Job> {
        let id = {
            let mut next = self.next.lock().unwrap_or_else(|p| p.into_inner());
            let id = *next;
            *next += 1;
            id
        };
        let job = Arc::new(Job {
            handle: JobHandle(id),
            kind: kind.to_owned(),
            session,
            started: Instant::now(),
            finished: Mutex::new(None),
            snapshot: watch::channel(Snapshot {
                state: JobState::Running,
                progress: None,
                result: None,
                error: None,
            })
            .0,
            task: Mutex::new(None),
        });
        let mut jobs = self.jobs.lock().unwrap_or_else(|p| p.into_inner());
        jobs.insert(id, job.clone());
        // Keep the most recent jobs only.
        while jobs.len() > 256 {
            let Some(first) = jobs.keys().next().copied() else {
                break;
            };
            jobs.remove(&first);
        }
        job
    }

    /// Runs `work` as the job's task.
    pub fn run<F>(&self, job: &Arc<Job>, work: F)
    where
        F: std::future::Future<Output = Result<Value, ApiError>> + Send + 'static,
    {
        let runner = job.clone();
        let handle = tokio::spawn(async move {
            let outcome = work.await;
            runner.finish(outcome);
        });
        *job.task.lock().unwrap_or_else(|p| p.into_inner()) = Some(handle.abort_handle());
    }

    pub fn get(&self, handle: JobHandle) -> Result<Arc<Job>, ApiError> {
        self.jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&handle.0)
            .cloned()
            .ok_or_else(|| {
                ApiError::not_found(format!(
                    "no job {handle}; jobs are kept until 256 newer ones exist"
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn jobs_finish_and_cancel() {
        let jobs = Jobs::new();
        let job = jobs.create("test", None);
        jobs.run(&job, async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok(json!({"done": true}))
        });
        assert_eq!(job.info().job_state, JobState::Running);
        let info = job.wait(Duration::from_secs(2)).await;
        assert_eq!(info.job_state, JobState::Done);
        assert_eq!(info.result, Some(json!({"done": true})));

        let slow = jobs.create("slow", None);
        jobs.run(&slow, async {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok(Value::Null)
        });
        assert!(slow.cancel());
        assert!(!slow.cancel());
        assert_eq!(
            jobs.get(slow.handle).unwrap().info().job_state,
            JobState::Cancelled
        );
        assert!(jobs.get(JobHandle(99)).is_err());
    }
}
