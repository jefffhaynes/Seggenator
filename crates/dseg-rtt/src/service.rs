//! RTT running on its own thread, for servers and user interfaces.
//!
//! [`RttService`] owns an [`RttSession`] and a memory access handle and polls on a
//! dedicated thread. Clients read the shared [`RttLog`] directly (cursor reads, queries,
//! waits and summaries need no round trip to the thread) and send everything else (down
//! channel writes, markers, triggers, taps) as commands, which wake the thread at once.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use dseg_core::MemoryAccess;
use serde::Serialize;

use crate::log::RttLog;
use crate::session::{
    ChannelStatus, Fired, HaltHook, RttSession, SessionConfig, SessionStats, Trigger,
};

/// Hooks into the system that owns the target.
#[derive(Default)]
pub struct ServiceHooks {
    /// Halts the core for triggers; without it, a Cortex-M halt request is written to
    /// `DHCSR`.
    pub halt: Option<HaltHook>,
    /// Returns the next target reset the debug engine saw, if any, so the timeline shows
    /// resets that happen between polls.
    pub resets: Option<Box<dyn FnMut() -> Option<String> + Send>>,
}

impl std::fmt::Debug for ServiceHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceHooks")
            .field("halt", &self.halt.is_some())
            .field("resets", &self.resets.is_some())
            .finish()
    }
}

/// What the service is doing, updated after every poll.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ServiceStatus {
    /// Whether RTT is attached.
    pub attached: bool,
    /// Why not, while searching.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
    /// Configured channels.
    pub channels: Vec<ChannelStatus>,
    /// Counters.
    pub stats: SessionStats,
    /// Triggers that fired, most recent last (at most 100).
    pub fired: Vec<Fired>,
    /// Set when a stop trigger fired: whether it was a success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped: Option<bool>,
    /// Whether the polling thread has ended.
    pub finished: bool,
}

type Reply<T> = Sender<T>;

enum Command {
    Send {
        channel: usize,
        data: Vec<u8>,
        timeout: Duration,
        reply: Reply<Result<usize, String>>,
    },
    Mark(String, Reply<u64>),
    Trigger(Trigger),
    Tap(usize, Reply<Receiver<Vec<u8>>>),
    Drain(Reply<()>),
    Stop,
}

/// RTT polling on its own thread. See the [module docs](self).
#[derive(Debug)]
pub struct RttService {
    log: RttLog,
    commands: Sender<Command>,
    status: Arc<Mutex<ServiceStatus>>,
    thread: Option<JoinHandle<()>>,
}

impl RttService {
    /// Starts polling through `mem` on a new thread.
    pub fn start<M>(mem: M, config: SessionConfig, log: RttLog, hooks: ServiceHooks) -> Self
    where
        M: MemoryAccess + Send + 'static,
    {
        Self::start_session(mem, RttSession::new(config, log), hooks)
    }

    /// Starts polling with a session that is already set up (clock, triggers).
    pub fn start_session<M>(mut mem: M, session: RttSession, mut hooks: ServiceHooks) -> Self
    where
        M: MemoryAccess + Send + 'static,
    {
        let log = session.log().clone();
        let (commands, rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(ServiceStatus::default()));
        let shared = status.clone();
        let mut session = match hooks.halt.take() {
            Some(h) => session.with_halt_hook(h),
            None => session,
        };
        let thread = std::thread::Builder::new()
            .name("rtt-poll".into())
            .spawn(move || {
                let mut wait = Duration::ZERO;
                let mut drained = Vec::new();
                loop {
                    let command = match rx.recv_timeout(wait) {
                        Ok(c) => Some(c),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => Some(Command::Stop),
                    };
                    match command {
                        Some(Command::Stop) => break,
                        Some(Command::Send {
                            channel,
                            data,
                            timeout,
                            reply,
                        }) => {
                            let r = session
                                .send(&mut mem, channel, &data, timeout)
                                .map_err(|e| e.to_string());
                            let _ = reply.send(r);
                        }
                        Some(Command::Mark(text, reply)) => {
                            let _ = reply.send(session.mark(&text));
                        }
                        Some(Command::Trigger(t)) => session.add_trigger(t),
                        Some(Command::Tap(channel, reply)) => {
                            let _ = reply.send(session.tap(channel));
                        }
                        Some(Command::Drain(reply)) => drained.push(reply),
                        None => {}
                    }
                    if let Some(resets) = hooks.resets.as_mut() {
                        while let Some(reason) = resets() {
                            session.note_reset(&reason);
                        }
                    }
                    let report = session.poll(&mut mem);
                    wait = report.next_poll;
                    let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
                    s.attached = report.attached;
                    s.waiting_for = report.waiting_for.clone();
                    s.channels = session.channels();
                    s.stats = session.stats().clone();
                    if let Some(success) = report.stop() {
                        s.stopped.get_or_insert(success);
                    }
                    s.fired.extend(report.fired);
                    let excess = s.fired.len().saturating_sub(100);
                    s.fired.drain(..excess);
                    drop(s);
                    for reply in drained.drain(..) {
                        let _ = reply.send(());
                    }
                }
                session.detach(&mut mem);
                shared.lock().unwrap_or_else(|p| p.into_inner()).finished = true;
            })
            .expect("spawning the RTT polling thread");
        Self {
            log,
            commands,
            status,
            thread: Some(thread),
        }
    }

    /// The shared log.
    pub fn log(&self) -> &RttLog {
        &self.log
    }

    /// The status as of the last poll.
    pub fn status(&self) -> ServiceStatus {
        self.status
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn ask<T>(&self, make: impl FnOnce(Reply<T>) -> Command) -> Option<T> {
        let (tx, rx) = mpsc::channel();
        self.commands.send(make(tx)).ok()?;
        rx.recv().ok()
    }

    /// Writes to a down channel, waiting up to `timeout` for room, and returns the bytes
    /// written. Blocks until the polling thread has done it, which is normally a few
    /// milliseconds; async callers should use a blocking task.
    pub fn send(&self, channel: usize, data: &[u8], timeout: Duration) -> Result<usize, String> {
        self.ask(|reply| Command::Send {
            channel,
            data: data.to_vec(),
            timeout,
            reply,
        })
        .unwrap_or_else(|| Err("the RTT service has stopped".into()))
    }

    /// Drops a marker on the timeline and returns its `seq`.
    pub fn mark(&self, text: &str) -> Option<u64> {
        self.ask(|reply| Command::Mark(text.to_owned(), reply))
    }

    /// Polls the target now and returns once what it had written is in the log, or
    /// after `timeout`. Use it when the core has just halted, so that the last lines the
    /// firmware wrote, such as a fault handler's message, are read before anyone looks.
    /// Returns whether the poll finished in time. Blocks; async callers should use a
    /// blocking task.
    pub fn drain(&self, timeout: Duration) -> bool {
        let (tx, rx) = mpsc::channel();
        if self.commands.send(Command::Drain(tx)).is_err() {
            return false;
        }
        rx.recv_timeout(timeout).is_ok()
    }

    /// Adds a trigger.
    pub fn add_trigger(&self, trigger: Trigger) {
        let _ = self.commands.send(Command::Trigger(trigger));
    }

    /// Raw bytes of an up channel as they arrive; see [`RttSession::tap`].
    pub fn tap(&self, channel: usize) -> Option<Receiver<Vec<u8>>> {
        self.ask(|reply| Command::Tap(channel, reply))
    }

    /// Stops polling, restores channel modes and waits for the thread to end.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        let _ = self.commands.send(Command::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.log.flush();
    }
}

impl Drop for RttService {
    fn drop(&mut self) {
        self.shutdown();
    }
}
