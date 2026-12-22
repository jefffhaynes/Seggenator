//! The debug server: the public API (`dseg-api`) implemented on the probe engine
//! (`dseg-engine`), with symbols and source lines (`dseg-sym`) and RTT (`dseg-rtt`).
//!
//! The server adds what several clients sharing one probe need:
//!
//! - **Leases.** One client at a time controls a session (halts, steps, writes). A client
//!   gets the lease by making a control call while nobody else is active; a person always
//!   takes it from an agent; an idle lease passes to the next caller.
//! - **Confirmations.** Calls that cannot be undone, such as writes to option bytes, wait
//!   for a person to approve them (`confirm.grant`), whoever makes them.
//! - **The journal.** Every call that changes something, and every target event, with who
//!   did it, for `record.query`.
//! - **Events and jobs.** `events.wait` and `job.wait` block until something happens, so
//!   clients that can only make requests never poll.
//! - **Idempotency.** A call repeated with the same `_meta.idempotency_key` gets the first
//!   call's answer instead of running twice.
//!
//! ```no_run
//! # async fn demo() {
//! use std::sync::Arc;
//! use dseg_api::{ApiExt, ClientInfo, ClientKind};
//! use dseg_api::methods::probe::ProbeList;
//!
//! let engine = dseg_engine::Engine::new(Default::default());
//! let server = dseg_server::Server::new(engine, dseg_server::ServerConfig::default());
//! let me = Arc::new(ClientInfo::new(1, "example", ClientKind::Agent));
//! let probes = server.invoke(me, ProbeList {}).await.unwrap();
//! println!("{}", probes.summary);
//! # }
//! ```

#![warn(missing_docs)]

mod condition;
mod confirm;
mod convert;
mod events;
mod fault;
mod handlers;
mod image;
mod jobs;
mod journal;
mod pump;
mod rtt;
mod run_until;
mod session;
mod shared;
pub mod sim;
mod stepping;
mod symbolic;
mod target_mem;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dseg_api::api::{Api, BoxFuture, Call, Router};
use dseg_api::error::ApiResult;
use serde_json::Value;

use crate::shared::{Inner, Shared};

/// How the server behaves.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// Name reported by api.describe, such as "dsegd 0.1.0".
    pub name: String,
    /// Also append the journal to this file, as JSON Lines.
    pub journal_path: Option<PathBuf>,
    /// How long a lease holder may stay silent before another client can take control.
    pub lease_idle: Duration,
    /// How long a confirmation request waits for a person.
    pub confirmation_ttl: Duration,
    /// Capture RTT on every session from the moment it opens.
    pub rtt: bool,
    /// Make flash programming wait for a person's confirmation, as irreversible calls do.
    pub confirm_writes: bool,
    /// Firmware images to load when a session opens on one of these probes without an
    /// image of its own, such as the ELF of a simulated board.
    pub images: Vec<(dseg_engine::ProbeId, PathBuf)>,
    /// CMSIS-Packs describing chips outside the built-in families: `.pack` or `.pdsc`
    /// files, unpacked packs, or directories of packs. Searched after a session.open
    /// call's own pack and before the packs installed in the CMSIS pack root.
    pub packs: Vec<PathBuf>,
    /// Set when the server is a process of its own, which `server.stop` may end: whoever
    /// runs it then ends the process once [`Server::stopped`] returns.
    pub process: Option<ServerProcess>,
}

/// The process a server runs as.
#[derive(Clone, Debug)]
pub struct ServerProcess {
    /// A dseg command started it because none was running, rather than a person.
    pub background: bool,
    /// The program file it runs, as it was when the server started.
    pub program: Option<ProgramFile>,
}

/// A program file at one moment, to tell later whether it was replaced.
#[derive(Clone, Debug)]
pub struct ProgramFile {
    path: PathBuf,
    modified: Option<std::time::SystemTime>,
    len: u64,
}

impl ProgramFile {
    /// The file this process runs, or `None` if it cannot be found. Call it as the process
    /// starts, before anything can replace the file.
    pub fn current() -> Option<ProgramFile> {
        Self::at(std::env::current_exe().ok()?)
    }

    fn at(path: PathBuf) -> Option<ProgramFile> {
        let metadata = std::fs::metadata(&path).ok()?;
        Some(ProgramFile {
            modified: metadata.modified().ok(),
            len: metadata.len(),
            path,
        })
    }

    /// Whether another file is in its place now.
    pub fn replaced(&self) -> bool {
        Self::at(self.path.clone())
            .is_some_and(|now| (now.modified, now.len) != (self.modified, self.len))
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            name: format!("dsegd {}", env!("CARGO_PKG_VERSION")),
            journal_path: None,
            lease_idle: Duration::from_secs(120),
            confirmation_ttl: Duration::from_secs(300),
            rtt: true,
            confirm_writes: false,
            images: Vec::new(),
            packs: Vec::new(),
            process: None,
        }
    }
}

/// How long the answer to a call with an idempotency key is kept.
const IDEMPOTENCY_TTL: Duration = Duration::from_secs(600);

/// A call made with an idempotency key: still running, or its answer.
enum Answer {
    Running(tokio::sync::watch::Receiver<Option<ApiResult<Value>>>),
    Done(ApiResult<Value>),
}

/// Who an idempotency key belongs to: the client's name and kind, not its connection, so
/// that a client which reconnects after losing an answer (the usual way answers are
/// lost) still gets the first call's answer instead of running the call again.
type KeyOwner = (String, dseg_api::ClientKind, String);

/// A call made with an idempotency key, as remembered for repeats.
struct First {
    at: Instant,
    method: String,
    params: Value,
    answer: Answer,
}

/// Answers kept for repeated calls, by client and idempotency key.
#[derive(Default)]
struct Remembered {
    answers: HashMap<KeyOwner, First>,
}

/// The debug server. Cheap to clone; clones share everything.
///
/// It implements [`Api`], so in-process clients call it directly and
/// `dseg_api::rpc::serve_connection` serves it over a socket.
#[derive(Clone)]
pub struct Server {
    router: Arc<Router<Shared>>,
    shared: Shared,
    remembered: Arc<Mutex<Remembered>>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("name", &self.shared.config.name)
            .finish_non_exhaustive()
    }
}

impl Server {
    /// Starts a server on an engine. Must be called inside a Tokio runtime: the server
    /// follows the engine's events on a task of its own.
    pub fn new(engine: dseg_engine::Engine, config: ServerConfig) -> Server {
        let inner = Inner::new(engine, config);
        if let Some(path) = &inner.config.journal_path
            && let Err(e) = inner.journal.persist_to(path)
        {
            tracing::warn!("cannot write the journal to {}: {e}", path.display());
        }
        let shared = Shared(Arc::new(inner));
        pump::start(&shared);
        Server {
            router: Arc::new(handlers::router(shared.clone())),
            shared,
            remembered: Arc::default(),
        }
    }

    /// The engine the server runs on.
    pub fn engine(&self) -> &dseg_engine::Engine {
        &self.shared.engine
    }

    /// Methods the server answers.
    pub fn methods(&self) -> Vec<&'static str> {
        self.router.methods()
    }

    /// Tells the server a client connected, so that `server.stop` does not end the server
    /// under a client that has not called anything yet.
    pub fn client_connected(&self, client: u64) {
        self.shared.client_connected(client);
    }

    /// Returns once a `server.stop` call is to end the server, and its answer has had time
    /// to go out. No session opens from then on.
    pub async fn stopped(&self) {
        let mut stopping = self.shared.stopping.subscribe();
        if stopping.wait_for(|stopping| *stopping).await.is_err() {
            // The sender lives as long as the server does.
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    /// Tells the server a client disconnected: its leases are released at once instead of
    /// waiting for them to go idle.
    pub fn client_gone(&self, client: u64) {
        self.shared.release_leases_of(client);
    }

    /// Closes every session, resuming halted cores, and releases the probes.
    pub async fn shutdown(&self) {
        self.shared.close_all().await;
    }
}

impl Api for Server {
    fn call(&self, call: Call) -> BoxFuture<'_, ApiResult<Value>> {
        let client = call.client.id;
        Box::pin(async move {
            let mut answer = self.call_once(call).await;
            if let Ok(value) = &mut answer {
                self.hide_own_lease(client, value);
            }
            answer
        })
    }
}

impl Server {
    /// The state block names who controls the session only when that is someone other
    /// than the caller, so a client that holds the lease is not told that it does.
    fn hide_own_lease(&self, client: u64, answer: &mut Value) {
        let Some(state) = answer.get_mut("state").and_then(Value::as_object_mut) else {
            return;
        };
        if !state.contains_key("controlled_by") {
            return;
        }
        let holder = state
            .get("session")
            .and_then(|s| serde_json::from_value::<dseg_api::SessionHandle>(s.clone()).ok())
            .and_then(|h| self.shared.find_session(h))
            .and_then(|ses| ses.lease_holder());
        if holder == Some(client) {
            state.remove("controlled_by");
        }
    }

    /// Runs a call once per idempotency key: a repeat gets the first call's answer.
    fn call_once(&self, call: Call) -> BoxFuture<'_, ApiResult<Value>> {
        let Some(key) = call.meta.idempotency_key.clone() else {
            return self.router.call(call);
        };
        let id: KeyOwner = (call.client.name.clone(), call.client.kind, key);
        let method = call.method.clone();
        let params = call.params.clone();
        Box::pin(async move {
            let (tx, rx) = tokio::sync::watch::channel(None);
            let earlier = {
                let mut remembered = self.remembered.lock().unwrap_or_else(|p| p.into_inner());
                remembered
                    .answers
                    .retain(|_, first| first.at.elapsed() < IDEMPOTENCY_TTL);
                match remembered.answers.get(&id) {
                    Some(first) if first.method != method || first.params != params => {
                        return Err(dseg_api::ApiError::invalid_params(format!(
                            "idempotency key {:?} was already used for a different call ({}); use a new key for each distinct call",
                            id.2, first.method
                        )));
                    }
                    Some(First {
                        answer: Answer::Done(answer),
                        ..
                    }) => return answer.clone(),
                    Some(First {
                        answer: Answer::Running(rx),
                        ..
                    }) => Some(rx.clone()),
                    None => {
                        remembered.answers.insert(
                            id.clone(),
                            First {
                                at: Instant::now(),
                                method: method.clone(),
                                params: params.clone(),
                                answer: Answer::Running(rx),
                            },
                        );
                        None
                    }
                }
            };
            // The same call is already running: wait for its answer.
            if let Some(mut rx) = earlier {
                return match rx.wait_for(Option::is_some).await {
                    Ok(answer) => answer.clone().unwrap_or_else(|| {
                        Err(dseg_api::ApiError::internal(
                            "the earlier call gave no answer",
                        ))
                    }),
                    Err(_) => Err(dseg_api::ApiError::internal(
                        "the earlier call with this idempotency key was abandoned; repeat with a new key",
                    )),
                };
            }
            let answer = self.router.call(call).await;
            let keep = match &answer {
                Ok(_) => true,
                Err(e) => !e.retryable,
            };
            {
                let mut remembered = self.remembered.lock().unwrap_or_else(|p| p.into_inner());
                if keep {
                    remembered.answers.insert(
                        id,
                        First {
                            at: Instant::now(),
                            method,
                            params,
                            answer: Answer::Done(answer.clone()),
                        },
                    );
                } else {
                    remembered.answers.remove(&id);
                }
            }
            tx.send_replace(Some(answer.clone()));
            answer
        })
    }
}
