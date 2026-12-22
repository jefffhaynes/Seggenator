//! The GDB server: the GDB remote serial protocol on TCP, as a client of the debug API.
//!
//! GDB, and the IDEs that drive it (VS Code with Cortex-Debug, Eclipse-based IDEs such as
//! STM32CubeIDE, CLion), connect with `target extended-remote localhost:3333`. Like the
//! MCP server, this crate holds no debugging logic of its own: each packet becomes calls to
//! the debug API ([`dseg_api::Api`]), in process or through the debug server's socket. So
//! GDB shares the target with every other client of the debug server: an agent can read
//! RTT or variables while a person steps in their IDE, the app shows what GDB did, and
//! control passes between them by the server's leases.
//!
//! What GDB gets:
//!
//! - A target description with the core, system and floating-point registers of the core,
//!   and a memory map, so that `load` programs flash through `flash.program` (verified,
//!   only the sectors the image touches) and breakpoints in flash use hardware comparators.
//! - Breakpoints (`break`, `hbreak`) on the core's hardware comparators, except in RAM on
//!   cores whose comparators cannot reach it (FPB revision 1: the Cortex-M3 and M4), where
//!   the debug API writes a `BKPT` instruction instead and hides it from memory reads.
//!   Watchpoints (`watch`, `rwatch`, `awatch`) use the data watchpoint comparators. GDB removes and
//!   re-inserts breakpoints at every stop; the server only changes the target's
//!   comparators when the set GDB wants differs when the core next runs.
//! - Run control: continue, interrupt (Ctrl-C), instruction step, and `run`, which resets
//!   the target and starts it again.
//! - A fault stops with SIGSEGV, and the debug server's diagnosis (the fault, its cause and
//!   the faulting line) is printed in GDB's console. A halt that another client made is
//!   printed too, with who controls the target.
//! - `monitor` commands: `reset`, `halt`, `go`, `fault`, `status`, and `call`, which makes
//!   any API call (`monitor call rtt.read {"max_lines": 5}`). `monitor help` lists them.
//!
//! One GDB connects at a time; another is refused until it leaves. The server serves core
//! 0 of the session, the core the debug API's breakpoints and watchpoints apply to.
//!
//! ```no_run
//! # async fn demo(api: std::sync::Arc<dyn dseg_api::Api>) -> std::io::Result<()> {
//! use std::sync::Arc;
//! use dseg_api::{ClientInfo, ClientKind, SessionHandle};
//!
//! let me = Arc::new(ClientInfo::new(dseg_api::rpc::next_client_id(), "gdb", ClientKind::Person));
//! let gdb = dseg_gdb::GdbServer::new(api, me, SessionHandle(1))
//!     .await
//!     .map_err(std::io::Error::other)?;
//! let listener = tokio::net::TcpListener::bind("127.0.0.1:3333").await?;
//! gdb.serve(listener).await
//! # }
//! ```

#![warn(missing_docs)]

mod conn;
mod monitor;
mod packet;
mod target;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dseg_api::methods::chip::ChipInfo;
use dseg_api::{Api, ApiError, ApiExt, ApiResult, ClientInfo, Method, SessionHandle};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::target::Target;

/// Receives one line about each thing the server did: connections, loads, errors.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// A GDB server for one core of a session. Cheap to clone; clones share everything.
#[derive(Clone)]
pub struct GdbServer {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for GdbServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GdbServer")
            .field("session", &self.inner.session)
            .field("target", &self.inner.target.describe())
            .finish_non_exhaustive()
    }
}

pub(crate) struct Inner {
    api: Arc<dyn Api>,
    client: Arc<ClientInfo>,
    session: SessionHandle,
    target: Target,
    log: Mutex<Log>,
    /// Whether a GDB is connected.
    busy: AtomicBool,
    /// Set to end every connection, for [`GdbServer::shutdown`].
    stop: watch::Sender<bool>,
}

impl Inner {
    /// Calls `M` as this server's client.
    pub(crate) async fn call<M: Method>(&self, params: M) -> ApiResult<M::Output> {
        self.api.invoke(self.client.clone(), params).await
    }

    pub(crate) fn log(&self, line: &str) {
        let log = self.log.lock().unwrap_or_else(|p| p.into_inner()).clone();
        log(line);
    }
}

impl GdbServer {
    /// A server for core 0 of `session`, making its calls through `api` as `client`.
    ///
    /// When `api` is a connection to the debug server, the server attributes the calls to
    /// the identity the connection gave with `client.hello`; give the same name and kind
    /// in `client`.
    pub async fn new(
        api: Arc<dyn Api>,
        client: Arc<ClientInfo>,
        session: SessionHandle,
    ) -> ApiResult<GdbServer> {
        let chip = api
            .invoke(
                client.clone(),
                ChipInfo {
                    session: Some(session),
                },
            )
            .await?;
        let target = Target::new(&chip.data, 0).ok_or_else(|| {
            ApiError::unsupported(format!("{} has no core 0 to debug", chip.data.name))
        })?;
        let (stop, _) = watch::channel(false);
        let log: Log = Arc::new(|line: &str| tracing::info!("{line}"));
        Ok(GdbServer {
            inner: Arc::new(Inner {
                api,
                client,
                session,
                target,
                log: Mutex::new(log),
                busy: AtomicBool::new(false),
                stop,
            }),
        })
    }

    /// Sends the server's log lines to `log` instead of `tracing`.
    pub fn on_log(&self, log: impl Fn(&str) + Send + Sync + 'static) {
        *self.inner.log.lock().unwrap_or_else(|p| p.into_inner()) = Arc::new(log);
    }

    /// The session served.
    pub fn session(&self) -> SessionHandle {
        self.inner.session
    }

    /// One line about the target, such as "STM32F407VG core 0 (armv7e-m with FPU)".
    pub fn describe(&self) -> String {
        self.inner.target.describe()
    }

    /// Accepts GDB connections until accepting fails or the task is cancelled. Each
    /// connection is served on a task of its own; one that arrives while a GDB is
    /// connected is refused.
    pub async fn serve(&self, listener: TcpListener) -> std::io::Result<()> {
        loop {
            let (stream, peer) = listener.accept().await?;
            if self.inner.busy.swap(true, Ordering::SeqCst) {
                self.inner.log(&format!(
                    "refused GDB from {peer}: another GDB is connected"
                ));
                drop(stream);
                continue;
            }
            let _ = stream.set_nodelay(true);
            self.inner.log(&format!("GDB connected from {peer}"));
            let server = self.clone();
            tokio::spawn(async move {
                let result = conn::serve(server.inner.clone(), stream).await;
                server.inner.busy.store(false, Ordering::SeqCst);
                match result {
                    Ok(()) => server.inner.log(&format!("GDB from {peer} disconnected")),
                    Err(e) => server
                        .inner
                        .log(&format!("GDB from {peer} disconnected: {e}")),
                }
            });
        }
    }

    /// Serves one GDB connection on `stream` until GDB disconnects or the server shuts
    /// down. Fails with [`std::io::ErrorKind::AddrInUse`] while another GDB is connected.
    pub async fn serve_connection<S>(&self, stream: S) -> std::io::Result<()>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        if self.inner.busy.swap(true, Ordering::SeqCst) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                "another GDB is connected",
            ));
        }
        let result = conn::serve(self.inner.clone(), stream).await;
        self.inner.busy.store(false, Ordering::SeqCst);
        result
    }

    /// Ends the connected GDB's session, if there is one, the way a disconnect would: its
    /// breakpoints and watchpoints are removed from the target, a core it left halted
    /// while holding control runs again, and control of the session is released. Waits up
    /// to ten seconds for that to finish.
    pub async fn shutdown(&self) {
        self.inner.stop.send_replace(true);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.inner.busy.load(Ordering::SeqCst) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
