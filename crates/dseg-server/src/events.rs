//! The server's event log: target and server events with sequence numbers, so that clients
//! wait for the next one instead of polling.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use dseg_api::handle::SessionHandle;
use dseg_api::methods::events::{Event, EventKind};
use serde_json::Value;
use tokio::sync::watch;

/// Events kept for clients that fall behind.
const KEEP: usize = 4096;

pub(crate) struct EventLog {
    events: Mutex<VecDeque<Event>>,
    latest: watch::Sender<u64>,
}

pub(crate) fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

impl EventLog {
    pub fn new() -> Self {
        Self {
            events: Mutex::new(VecDeque::new()),
            latest: watch::channel(0).0,
        }
    }

    /// Appends an event that happens now and wakes waiters. Returns its sequence number.
    pub fn push(
        &self,
        session: Option<SessionHandle>,
        kind: EventKind,
        summary: impl Into<String>,
        detail: Value,
    ) -> u64 {
        self.push_at(now_us(), session, kind, summary, detail)
    }

    /// Appends an event that happened at `time_us`, which is earlier than now when the
    /// engine's events take a moment to reach this log.
    pub fn push_at(
        &self,
        time_us: u64,
        session: Option<SessionHandle>,
        kind: EventKind,
        summary: impl Into<String>,
        detail: Value,
    ) -> u64 {
        let mut events = self.events.lock().unwrap_or_else(|p| p.into_inner());
        let seq = *self.latest.borrow() + 1;
        events.push_back(Event {
            seq,
            time_us,
            session,
            kind,
            summary: summary.into(),
            detail,
        });
        while events.len() > KEEP {
            events.pop_front();
        }
        drop(events);
        self.latest.send_replace(seq);
        seq
    }

    /// Sequence number of the newest event; 0 before the first.
    pub fn latest(&self) -> u64 {
        *self.latest.borrow()
    }

    fn find(
        &self,
        after: u64,
        session: Option<SessionHandle>,
        kinds: &[EventKind],
    ) -> Option<Event> {
        let events = self.events.lock().unwrap_or_else(|p| p.into_inner());
        events
            .iter()
            .find(|e| {
                e.seq > after
                    && (kinds.is_empty() || kinds.contains(&e.kind))
                    && (session.is_none() || e.session.is_none() || e.session == session)
            })
            .cloned()
    }

    /// The first event after `after` that matches, waiting up to `timeout` for one.
    pub async fn wait(
        &self,
        after: u64,
        session: Option<SessionHandle>,
        kinds: &[EventKind],
        timeout: Duration,
    ) -> Option<Event> {
        let mut changes = self.latest.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(e) = self.find(after, session, kinds) {
                return Some(e);
            }
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Ok(Ok(())) => continue,
                _ => return self.find(after, session, kinds),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn waiters_wake_on_matching_events() {
        let log = std::sync::Arc::new(EventLog::new());
        let s = Some(SessionHandle(1));
        log.push(s, EventKind::Resume, "resumed", Value::Null);
        let waiter = {
            let log = log.clone();
            tokio::spawn(async move {
                log.wait(1, s, &[EventKind::Halt], Duration::from_secs(2))
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        log.push(
            Some(SessionHandle(2)),
            EventKind::Halt,
            "other",
            Value::Null,
        );
        log.push(s, EventKind::Reset, "reset", Value::Null);
        log.push(s, EventKind::Halt, "halted", Value::Null);
        let event = waiter.await.unwrap().unwrap();
        assert_eq!(event.seq, 4);
        assert_eq!(event.summary, "halted");
        assert!(
            log.wait(4, s, &[], Duration::from_millis(10))
                .await
                .is_none()
        );
    }
}
