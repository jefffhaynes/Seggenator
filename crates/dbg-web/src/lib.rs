//! Serves the debug app on localhost.
//!
//! One HTTP server on a loopback address carries two things:
//!
//! - **The app's web front end**, built from `app/` and embedded in this crate (see
//!   `build.rs`), or served from a directory during development.
//! - **The public API** as JSON-RPC 2.0 over a WebSocket at `/rpc`. Each WebSocket message
//!   is one JSON-RPC message. Every socket is bridged either to
//!   [`dbg_api::rpc::serve_connection`] on an API in this process, or to a connection of
//!   its own to the debug server (see [`Backend`]), so the app speaks exactly the protocol
//!   the local socket transport speaks, including `client.hello`, and can do nothing
//!   another client can't.
//!
//! A web page on any other site can try to open a WebSocket to localhost, so `/rpc` checks
//! three things before it upgrades: the `Host` header names the loopback address the server
//! listens on (which defeats DNS rebinding), a browser's `Origin` is the server's own (or
//! one listed in [`WebOptions::extra_origins`]), and the request carries the per-launch
//! token from [`WebServer::url`].

#![warn(missing_docs)]

mod assets;
mod bridge;
mod guard;

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use dbg_api::Api;
use dbg_api::api::BoxFuture;
use dbg_api::client::{ClientInfo, ClientKind};
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

pub use assets::has_embedded_app;

/// Path of the JSON-RPC WebSocket.
pub const RPC_PATH: &str = "/rpc";

/// A byte stream to a debug server: what is read from it, and what is written to it.
pub type ServerStream = (
    Box<dyn AsyncRead + Send + Unpin>,
    Box<dyn AsyncWrite + Send + Unpin>,
);

/// Opens a new connection to a debug server, speaking newline-delimited JSON-RPC.
#[derive(Clone)]
pub struct Connector(
    pub Arc<dyn Fn() -> BoxFuture<'static, io::Result<ServerStream>> + Send + Sync>,
);

impl std::fmt::Debug for Connector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Connector(..)")
    }
}

/// What answers the app's API calls.
#[derive(Clone)]
pub enum Backend {
    /// An API in this process. Each socket is a client of it, named
    /// [`WebOptions::client_name`] until it sends `client.hello`.
    Local(Arc<dyn Api>),
    /// A debug server elsewhere, such as `dbg daemon`. Each socket gets a connection of its
    /// own, so the server sees one client per app window and notices when it closes.
    Remote(Connector),
}

impl std::fmt::Debug for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Backend::Local(_) => "Backend::Local(..)",
            Backend::Remote(_) => "Backend::Remote(..)",
        })
    }
}

impl From<Arc<dyn Api>> for Backend {
    fn from(api: Arc<dyn Api>) -> Self {
        Backend::Local(api)
    }
}

/// Called with a client's id when its WebSocket closes, so the server can release what
/// the client held (such as control of a core) at once.
#[derive(Clone)]
pub struct OnDisconnect(pub Arc<dyn Fn(u64) + Send + Sync>);

impl std::fmt::Debug for OnDisconnect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OnDisconnect(..)")
    }
}

/// How to serve the app.
#[derive(Clone, Debug)]
pub struct WebOptions {
    /// Where to listen. Must be a loopback address; port 0 picks a free port.
    pub addr: SocketAddr,
    /// The token a page must present to open `/rpc`. Left out, a random one is made.
    pub token: Option<String>,
    /// Origins allowed besides the server's own, such as `http://localhost:5173` for the
    /// front end's development server.
    pub extra_origins: Vec<String>,
    /// Serve the front end from this directory instead of the embedded copy.
    pub assets_dir: Option<PathBuf>,
    /// Name a socket's calls are attributed to until it sends `client.hello`.
    pub client_name: String,
    /// Run when a socket served by a [`Backend::Local`] API closes.
    pub on_disconnect: Option<OnDisconnect>,
}

impl Default for WebOptions {
    fn default() -> Self {
        WebOptions {
            addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            token: None,
            extra_origins: Vec::new(),
            assets_dir: None,
            client_name: "app".to_owned(),
            on_disconnect: None,
        }
    }
}

/// Why the server could not start.
#[derive(Debug, thiserror::Error)]
pub enum WebError {
    /// The address is not a loopback address.
    #[error(
        "{0} is not a loopback address; the app serves the API without TLS, so it only listens on this machine"
    )]
    NotLoopback(SocketAddr),
    /// Listening failed.
    #[error("cannot listen on {addr}: {source}")]
    Bind {
        /// The address.
        addr: SocketAddr,
        /// What went wrong.
        source: io::Error,
    },
}

/// A running server.
#[derive(Debug)]
pub struct WebServer {
    addr: SocketAddr,
    token: String,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<io::Result<()>>,
}

impl WebServer {
    /// The address the server listens on.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// The token `/rpc` requires.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The URL that opens the app. The token travels in the fragment, so it never appears
    /// in a request line or a log.
    pub fn url(&self) -> String {
        format!("http://{}/#token={}", self.addr, self.token)
    }

    /// The WebSocket URL of the API, with the token.
    pub fn rpc_url(&self) -> String {
        format!("ws://{}{RPC_PATH}?token={}", self.addr, self.token)
    }

    /// Runs until the server stops with an error, or forever.
    pub async fn wait(mut self) -> io::Result<()> {
        let _keep = self.shutdown.take();
        match (&mut self.task).await {
            Ok(r) => r,
            Err(e) => Err(io::Error::other(e)),
        }
    }

    /// Stops accepting connections and waits for the server task to end.
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        let _ = (&mut self.task).await;
    }
}

#[derive(Clone)]
struct AppState {
    backend: Backend,
    guard: Arc<guard::Guard>,
    assets: Arc<assets::Assets>,
    client_name: Arc<str>,
    on_disconnect: Option<OnDisconnect>,
}

/// Starts serving the app on `options.addr`, with its API calls answered by `backend`.
pub async fn serve(
    backend: impl Into<Backend>,
    options: WebOptions,
) -> Result<WebServer, WebError> {
    let backend = backend.into();
    if !options.addr.ip().is_loopback() {
        return Err(WebError::NotLoopback(options.addr));
    }
    let listener = TcpListener::bind(options.addr)
        .await
        .map_err(|source| WebError::Bind {
            addr: options.addr,
            source,
        })?;
    let addr = listener.local_addr().map_err(|source| WebError::Bind {
        addr: options.addr,
        source,
    })?;
    let token = options.token.unwrap_or_else(guard::random_token);
    let state = AppState {
        backend,
        guard: Arc::new(guard::Guard::new(
            addr.port(),
            token.clone(),
            options.extra_origins,
        )),
        assets: Arc::new(assets::Assets::new(options.assets_dir)),
        client_name: options.client_name.into(),
        on_disconnect: options.on_disconnect,
    };
    let router = Router::new()
        .route(RPC_PATH, get(rpc))
        .fallback(get(asset))
        .with_state(state);
    let (tx, rx) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await
    });
    tracing::info!(%addr, "app server listening");
    Ok(WebServer {
        addr,
        token,
        shutdown: Some(tx),
        task,
    })
}

#[derive(Deserialize)]
struct RpcQuery {
    #[serde(default)]
    token: String,
}

async fn rpc(
    State(state): State<AppState>,
    Query(query): Query<RpcQuery>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if let Err(refusal) = state.guard.check_socket(&headers, &query.token) {
        tracing::warn!(?refusal, "refused an API socket");
        return (StatusCode::FORBIDDEN, refusal.to_string()).into_response();
    }
    let upgrade = upgrade.max_message_size(dbg_api::rpc::MAX_LINE);
    match state.backend.clone() {
        Backend::Local(api) => {
            let client = ClientInfo::new(
                dbg_api::rpc::next_client_id(),
                state.client_name.to_string(),
                ClientKind::Person,
            );
            let gone = state.on_disconnect.clone();
            upgrade.on_upgrade(move |socket| async move {
                let id = client.id;
                bridge::run_local(socket, api, client).await;
                if let Some(OnDisconnect(f)) = gone {
                    f(id);
                }
            })
        }
        Backend::Remote(connect) => {
            upgrade.on_upgrade(move |socket| bridge::run_remote(socket, connect))
        }
    }
}

async fn asset(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let Some(host) = state.guard.check_host(&headers) else {
        return (StatusCode::MISDIRECTED_REQUEST, "unknown host").into_response();
    };
    state.assets.respond(uri.path(), &host).await
}
