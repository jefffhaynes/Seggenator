//! Whether the target still answers the probe.
//!
//! A target stops answering when it loses power, when its cable comes loose or when it
//! sleeps too deeply for its debug port to run, and it can come back. The worker connects
//! to it again on every poll that fails. Only when that keeps failing does it count the
//! contact as lost, which clients see as
//! [`RunState::Unreachable`](crate::RunState::Unreachable).

use std::time::{Duration, Instant};

use crate::error::Error;
use crate::types::*;

/// How long polls must keep failing before the contact counts as lost. A chip coming out
/// of a reset can refuse accesses for some milliseconds.
const GRACE: Duration = Duration::from_millis(200);

/// The error of a call that needs the target while it does not answer.
pub(crate) fn unreachable() -> Error {
    Error::NoTarget(
        "the target stopped answering; the session goes on once it answers again".into(),
    )
}

/// The event that says a core stopped or went on while the target did not answer, if it
/// did: `before` is what it was doing then, `now` what it does since, and `was_reset`
/// whether it was reset in between.
pub(crate) fn change(before: RunState, now: CoreState, was_reset: bool) -> Option<EventKind> {
    let stopped = |run| matches!(run, RunState::Halted | RunState::LockedUp);
    if stopped(now.run) && (now.run != before || was_reset) {
        Some(EventKind::Halted {
            core: now.id,
            reason: now.halt_reason.unwrap_or(HaltReason::Unknown),
            pc: now.pc,
        })
    } else if stopped(before) && !stopped(now.run) {
        Some(EventKind::Resumed { core: now.id })
    } else {
        None
    }
}

/// Tracks failed polls.
#[derive(Debug, Default)]
pub(crate) struct Contact {
    failing_since: Option<Instant>,
    lost: bool,
}

impl Contact {
    /// Whether the target has stopped answering.
    pub fn is_lost(&self) -> bool {
        self.lost
    }

    /// Notes a poll that failed even after connecting again. Returns true when that makes
    /// the contact count as lost, which it does once.
    pub fn failed(&mut self) -> bool {
        let since = *self.failing_since.get_or_insert_with(Instant::now);
        if self.lost || since.elapsed() < GRACE {
            return false;
        }
        self.lost = true;
        true
    }

    /// Notes that the target answered. Returns whether the contact had been lost.
    pub fn answered(&mut self) -> bool {
        self.failing_since = None;
        std::mem::take(&mut self.lost)
    }
}
