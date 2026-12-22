//! State shared by every call: the engine, open sessions, the journal, events, jobs and
//! pending confirmations.

use std::collections::{BTreeMap, HashSet};
use std::ops::Deref;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use dseg_api::error::{ApiError, ApiResult};
use dseg_api::handle::{BreakpointHandle, SessionHandle};
use dseg_api::methods::events::EventKind;
use dseg_api::reply::Next;
use dseg_engine as engine;
use serde_json::{Value, json};

use crate::ServerConfig;
use crate::confirm::Confirmations;
use crate::events::EventLog;
use crate::jobs::Jobs;
use crate::journal::Journal;
use crate::session::Ses;

pub(crate) struct Inner {
    pub engine: engine::Engine,
    pub config: ServerConfig,
    sessions: Mutex<BTreeMap<u32, Arc<Ses>>>,
    pub journal: Journal,
    pub events: EventLog,
    pub jobs: Jobs,
    pub confirms: Confirmations,
    next_breakpoint: AtomicU32,
    /// Held while session.open finds or opens a session, so that two clients opening the
    /// same probe at once share one session instead of one of them failing with
    /// probe_busy.
    pub opening: tokio::sync::Mutex<()>,
    /// Clients whose connection has closed. Their long polls can still finish afterwards,
    /// and must not list them as users of a session again.
    gone: Mutex<HashSet<u64>>,
    /// Clients with an open connection.
    connected: Mutex<HashSet<u64>>,
    /// Whether the server is about to stop. Set with `opening` held, so that a session
    /// either is open before the server decides to stop or does not open.
    pub stopping: tokio::sync::watch::Sender<bool>,
}

/// The server's shared state; cheap to clone.
#[derive(Clone)]
pub(crate) struct Shared(pub Arc<Inner>);

impl Deref for Shared {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl Inner {
    pub fn new(engine: engine::Engine, config: ServerConfig) -> Inner {
        Inner {
            engine,
            confirms: Confirmations::new(config.confirmation_ttl),
            config,
            sessions: Mutex::new(BTreeMap::new()),
            journal: Journal::new(),
            events: EventLog::new(),
            jobs: Jobs::new(),
            next_breakpoint: AtomicU32::new(1),
            opening: tokio::sync::Mutex::new(()),
            gone: Mutex::new(HashSet::new()),
            connected: Mutex::new(HashSet::new()),
            stopping: tokio::sync::watch::Sender::new(false),
        }
    }

    fn map(&self) -> std::sync::MutexGuard<'_, BTreeMap<u32, Arc<Ses>>> {
        self.sessions.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Open sessions, oldest first.
    pub fn sessions(&self) -> Vec<Arc<Ses>> {
        self.map().values().cloned().collect()
    }

    pub fn find_session(&self, handle: SessionHandle) -> Option<Arc<Ses>> {
        self.map().get(&handle.0).cloned()
    }

    /// Whether `handle` is a session that is still listed although its probe stopped
    /// answering, so that nothing can be done with it but close it.
    pub fn is_dead(&self, handle: SessionHandle) -> bool {
        self.find_session(handle)
            .is_some_and(|s| !s.engine.is_open())
    }

    pub fn insert_session(&self, ses: Arc<Ses>) {
        self.map().insert(ses.handle.0, ses);
    }

    pub fn remove_session(&self, handle: SessionHandle) -> Option<Arc<Ses>> {
        self.map().remove(&handle.0)
    }

    /// The session a call names, or the only open one when it names none.
    pub fn session(&self, requested: Option<SessionHandle>) -> ApiResult<Arc<Ses>> {
        if let Some(handle) = requested {
            return self.find_session(handle).ok_or_else(|| {
                ApiError::not_found(format!("there is no open session {handle}"))
                    .hint("It may have been closed or its probe unplugged; session.list shows the open ones.")
                    .next(Next::new("session.list", json!({}), "See the open sessions."))
            });
        }
        let sessions = self.sessions();
        match sessions.len() {
            1 => Ok(sessions[0].clone()),
            0 => Err(ApiError::not_found("no session is open")
                .hint("Open one on a probe with session.open; with one probe plugged in it needs no parameters.")
                .next(Next::new("session.open", json!({}), "Attach to the target."))),
            n => Err(ApiError::invalid_params(format!(
                "{n} sessions are open ({}); say which with \"session\"",
                sessions
                    .iter()
                    .map(|s| format!("{} on {}", s.handle, s.chip().name))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .next(Next::new("session.list", json!({}), "See the open sessions."))),
        }
    }

    /// The session a call's raw parameters name, as the lease check sees it.
    pub fn session_of_params(&self, params: &Value) -> Option<Arc<Ses>> {
        let requested = match params.get("session") {
            None | Some(Value::Null) => None,
            Some(v) => Some(serde_json::from_value::<SessionHandle>(v.clone()).ok()?),
        };
        self.session(requested).ok()
    }

    pub fn next_breakpoint(&self) -> BreakpointHandle {
        BreakpointHandle(self.next_breakpoint.fetch_add(1, Ordering::Relaxed))
    }

    /// Notes that a client's connection opened.
    pub fn client_connected(&self, client: u64) {
        self.connected
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(client);
    }

    /// How many clients other than `client` are connected.
    pub fn connected_besides(&self, client: u64) -> usize {
        self.connected
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|c| **c != client)
            .count()
    }

    /// Releases every lease a client holds and forgets it as a user of sessions.
    pub fn release_leases_of(&self, client: u64) {
        self.connected
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&client);
        self.gone
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(client);
        for ses in self.sessions() {
            ses.forget_client(client);
            if ses.release(client) {
                self.events.push(
                    Some(ses.handle),
                    EventKind::Lease,
                    format!(
                        "control of {} was released: its holder disconnected",
                        ses.handle
                    ),
                    Value::Null,
                );
            }
        }
    }

    /// Whether the client's connection has closed.
    pub fn is_gone(&self, client: u64) -> bool {
        self.gone
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(&client)
    }

    /// Closes every session, resuming halted cores first.
    pub async fn close_all(&self) {
        for ses in self.sessions() {
            close_session(self, &ses, true).await;
        }
    }
}

/// Closes a session: clears the server's breakpoints, optionally resumes the cores,
/// stops RTT and releases the probe.
pub(crate) async fn close_session(inner: &Inner, ses: &Arc<Ses>, resume: bool) {
    let core = engine::CoreId(0);
    let addresses: Vec<u64> = {
        let mut bps = ses.breakpoints.lock().unwrap_or_else(|p| p.into_inner());
        bps.drain(..).map(|b| b.address).collect()
    };
    for address in addresses {
        let _ = ses.engine.clear_breakpoint(core, address).await;
    }
    if resume {
        for c in ses.engine.state().cores {
            if matches!(c.run, engine::RunState::Halted) {
                let _ = ses.engine.resume(c.id).await;
            }
        }
    }
    // Closing otherwise lets halted cores run and turns halting debug off.
    let _ = ses.engine.leave_halted_on_close(!resume).await;
    ses.stop_rtt();
    inner.remove_session(ses.handle);
    if let Err(e) = ses
        .engine
        .close_and_wait(std::time::Duration::from_secs(5))
        .await
    {
        tracing::warn!("{} did not release its probe in time: {e}", ses.handle);
    }
}
