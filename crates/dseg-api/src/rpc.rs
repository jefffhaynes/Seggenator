//! JSON-RPC 2.0 over byte streams: serving an [`Api`] and calling one.
//!
//! Messages are newline-delimited JSON: one request, response or batch per line. The
//! daemon listens on a local endpoint (a Unix socket, or a named pipe on Windows) and each
//! connection is one client. A client says who it is with `client.hello`; until it does it
//! is treated as an agent.
//!
//! A client that no longer wants an answer sends `rpc.cancel` with the request's id, as in
//! `{"jsonrpc": "2.0", "method": "rpc.cancel", "params": {"id": 7}}`. A call that is waiting,
//! such as `core.run_until`, then ends its wait and answers at once; other calls, and
//! requests already answered, are not affected.

use std::collections::HashMap;
use std::io;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{RwLock, mpsc, oneshot};

use crate::api::{Api, BoxFuture, Call, Cancel};
use crate::client::{ClientInfo, ClientKind};
use crate::error::{ApiError, ApiResult, ErrorKind, RpcErrorObject};
use crate::methods::api::{ClientHello, Hello};
use crate::reply::Reply;

/// Longest line accepted, in bytes.
pub const MAX_LINE: usize = 16 * 1024 * 1024;

static NEXT_CLIENT_ID: AtomicU64 = AtomicU64::new(1);

/// A fresh client id, unique in this process.
pub fn next_client_id() -> u64 {
    NEXT_CLIENT_ID.fetch_add(1, Ordering::Relaxed)
}

/// The calls running on a connection that can be cancelled, by request id as JSON text.
#[derive(Clone, Default)]
struct Running(Arc<Mutex<HashMap<String, Cancel>>>);

impl Running {
    fn calls(&self) -> std::sync::MutexGuard<'_, HashMap<String, Cancel>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Notes the calls that `message`, a request or a batch, makes. This happens as the
    /// message is read, before any call in it runs, so a cancel read after it finds them.
    fn add(&self, message: &Value) {
        let requests = match message {
            Value::Array(batch) => batch.as_slice(),
            one => std::slice::from_ref(one),
        };
        let mut calls = self.calls();
        for id in requests.iter().filter_map(|r| r.get("id")) {
            calls.insert(id.to_string(), Cancel::default());
        }
    }

    /// The signal of the call with this id.
    fn of(&self, id: &Value) -> Cancel {
        self.calls()
            .get(&id.to_string())
            .cloned()
            .unwrap_or_default()
    }

    fn remove(&self, id: &Value) {
        self.calls().remove(&id.to_string());
    }

    /// Answers `rpc.cancel`: cancels the call whose id is in `params`, if it still runs.
    fn cancel(&self, params: &Value) -> ApiResult<Value> {
        let Some(id) = params.get("id") else {
            return Err(ApiError::invalid_params(
                "rpc.cancel needs the id of the request to cancel",
            ));
        };
        let running = self.calls().get(&id.to_string()).cloned();
        if let Some(call) = &running {
            call.cancel();
        }
        Ok(json!({"cancelled": running.is_some()}))
    }
}

fn response_ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn response_err(id: Value, error: &ApiError) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": error.to_rpc()})
}

/// Serves one connection until the peer closes it.
///
/// `client` is who the connection belongs to until it sends `client.hello`.
pub async fn serve_connection<R, W>(
    api: Arc<dyn Api>,
    reader: R,
    writer: W,
    client: ClientInfo,
) -> io::Result<()>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_connection_with(api, reader, writer, client, || {}).await
}

/// Like [`serve_connection`], calling `closed` as soon as the peer closes its end, before
/// waiting for calls still running on the connection to finish. A server uses it to
/// release what the client held (such as control of a session) at once, rather than
/// after a long call the client will never see the answer to, such as a ten-minute
/// `core.run_until`.
pub async fn serve_connection_with<R, W>(
    api: Arc<dyn Api>,
    reader: R,
    writer: W,
    client: ClientInfo,
    closed: impl FnOnce() + Send,
) -> io::Result<()>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let client = Arc::new(RwLock::new(Arc::new(client)));
    let (tx, mut rx) = mpsc::channel::<String>(64);
    let writer_task = tokio::spawn(async move {
        let mut writer = writer;
        while let Some(line) = rx.recv().await {
            writer.write_all(line.as_bytes()).await?;
            writer.write_all(b"\n").await?;
            writer.flush().await?;
        }
        io::Result::Ok(())
    });

    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();
    let mut closed = Some(closed);
    let running = Running::default();
    loop {
        buf.clear();
        let n = match reader.read_until(b'\n', &mut buf).await {
            Ok(n) => n,
            Err(e) => {
                if let Some(closed) = closed.take() {
                    closed();
                }
                return Err(e);
            }
        };
        if n == 0 {
            break;
        }
        if buf.len() > MAX_LINE {
            let e = ApiError::new(
                ErrorKind::InvalidRequest,
                format!("Message longer than {MAX_LINE} bytes."),
            );
            let _ = tx.send(response_err(Value::Null, &e).to_string()).await;
            continue;
        }
        let text = String::from_utf8_lossy(&buf);
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                let error = ApiError::new(ErrorKind::InvalidRequest, format!("Parse error: {e}."));
                let mut object = error.to_rpc();
                object.code = -32700;
                let line = json!({"jsonrpc": "2.0", "id": null, "error": object}).to_string();
                let _ = tx.send(line).await;
                continue;
            }
        };
        running.add(&message);
        let api = api.clone();
        let client = client.clone();
        let running = running.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            let reply = match message {
                Value::Array(batch) if !batch.is_empty() => {
                    let mut replies = Vec::new();
                    for m in batch {
                        if let Some(r) = handle_message(&api, &client, &running, m).await {
                            replies.push(r);
                        }
                    }
                    (!replies.is_empty()).then_some(Value::Array(replies))
                }
                other => handle_message(&api, &client, &running, other).await,
            };
            if let Some(reply) = reply {
                let _ = tx.send(reply.to_string()).await;
            }
        });
    }
    if let Some(closed) = closed.take() {
        closed();
    }
    drop(tx);
    match writer_task.await {
        Ok(result) => result,
        Err(e) => Err(io::Error::other(e)),
    }
}

/// Handles one request object; returns its response, or `None` for a notification.
async fn handle_message(
    api: &Arc<dyn Api>,
    client: &Arc<RwLock<Arc<ClientInfo>>>,
    running: &Running,
    message: Value,
) -> Option<Value> {
    let Value::Object(mut object) = message else {
        let e = ApiError::new(
            ErrorKind::InvalidRequest,
            "A request must be a JSON object.",
        );
        return Some(response_err(Value::Null, &e));
    };
    let id = object.remove("id");
    let is_notification = id.is_none();
    let id = id.unwrap_or(Value::Null);
    let invalid = |why: &str| ApiError::new(ErrorKind::InvalidRequest, why.to_owned());
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(response_err(
            id,
            &invalid("The request must have \"jsonrpc\": \"2.0\"."),
        ));
    }
    let Some(Value::String(method)) = object.remove("method") else {
        return Some(response_err(
            id,
            &invalid("The request must have a string \"method\"."),
        ));
    };
    let params = object.remove("params").unwrap_or(Value::Object(Map::new()));
    let outcome = if method == "client.hello" {
        hello(client, params).await
    } else if method == "rpc.cancel" {
        running.cancel(&params)
    } else {
        let current = client.read().await.clone();
        match Call::json(current, method.clone(), params) {
            Ok(mut call) => {
                call.cancel = running.of(&id);
                call_catching_panics(api.clone(), call).await
            }
            Err(e) => Err(e),
        }
    };
    running.remove(&id);
    if is_notification {
        return None;
    }
    Some(match outcome {
        Ok(result) => response_ok(id, result),
        Err(e) => response_err(id, &e),
    })
}

/// Runs one call on a task of its own, so that a panic in its handler becomes an
/// `internal` error answer instead of a request that is never answered.
async fn call_catching_panics(api: Arc<dyn Api>, call: Call) -> ApiResult<Value> {
    let method = call.method.clone();
    match tokio::spawn(async move { api.call(call).await }).await {
        Ok(outcome) => outcome,
        Err(e) => {
            let why = if e.is_panic() {
                let payload = e.into_panic();
                payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "a panic".to_owned())
            } else {
                "it was cancelled".to_owned()
            };
            tracing::error!("{method} failed inside the server: {why}");
            Err(ApiError::internal(format!(
                "the server failed while handling {method}: {why}"
            )))
        }
    }
}

async fn hello(client: &Arc<RwLock<Arc<ClientInfo>>>, params: Value) -> ApiResult<Value> {
    let hello: ClientHello = crate::api::parse_params(&params)?;
    let mut guard = client.write().await;
    let info = ClientInfo {
        id: guard.id,
        name: hello.name,
        kind: hello.kind,
        version: hello.version,
    };
    *guard = Arc::new(info.clone());
    let reply = Reply::new(
        format!(
            "Hello, {}. Calls on this connection are attributed to you.",
            info.label()
        ),
        Hello {
            client: info,
            api_version: crate::API_VERSION.to_owned(),
        },
    );
    serde_json::to_value(reply).map_err(|e| ApiError::internal(e.to_string()))
}

/// Calls waiting for their answer, by request id, or `None` once the connection has closed
/// and no answer can come any more.
type Pending = Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Result<Value, RpcErrorObject>>>>>>;

/// An [`Api`] that forwards calls to a server over a JSON-RPC stream.
///
/// The server attributes calls to the identity sent with [`RpcClient::hello`], not to the
/// `client` of each [`Call`].
pub struct RpcClient {
    tx: mpsc::Sender<String>,
    pending: Pending,
    next_id: AtomicU64,
}

impl std::fmt::Debug for RpcClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RpcClient").finish_non_exhaustive()
    }
}

impl RpcClient {
    /// A client speaking over `reader` and `writer`. Spawns tasks on the current runtime.
    pub fn new<R, W>(reader: R, writer: W) -> RpcClient
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, mut rx) = mpsc::channel::<String>(64);
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        tokio::spawn(async move {
            let mut writer = writer;
            while let Some(line) = rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err()
                    || writer.write_all(b"\n").await.is_err()
                    || writer.flush().await.is_err()
                {
                    break;
                }
            }
        });
        let reader_pending = pending.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(reader);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let Ok(message) = serde_json::from_slice::<Value>(&buf) else {
                    continue;
                };
                let messages = match message {
                    Value::Array(items) => items,
                    other => vec![other],
                };
                for m in messages {
                    deliver(&reader_pending, m);
                }
            }
            // The connection closed: fail every call still waiting, and any made later.
            let waiting = reader_pending
                .lock()
                .ok()
                .and_then(|mut p| p.take())
                .unwrap_or_default();
            for (_, sender) in waiting {
                let _ = sender.send(Err(ApiError::new(
                    ErrorKind::Transport,
                    "The connection to the debug server closed before it answered.",
                )
                .to_rpc()));
            }
        });
        RpcClient {
            tx,
            pending,
            next_id: AtomicU64::new(1),
        }
    }

    /// Tells the server who this connection belongs to.
    pub async fn hello(&self, name: &str, kind: ClientKind) -> ApiResult<Hello> {
        let params = json!({"name": name, "kind": kind, "version": env!("CARGO_PKG_VERSION")});
        let value = self.request("client.hello", params).await?;
        let reply: Reply<Hello> =
            serde_json::from_value(value).map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(reply.data)
    }

    /// Sends one request and waits for its answer.
    pub async fn request(&self, method: &str, params: Value) -> ApiResult<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        let line =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        let gone = || {
            ApiError::new(
                ErrorKind::Transport,
                "The connection to the debug server is closed.",
            )
            .hint("Check that the daemon is running (dseg daemon), then reconnect.")
        };
        self.pending
            .lock()
            .map_err(|_| ApiError::internal("client state poisoned"))?
            .as_mut()
            .ok_or_else(gone)?
            .insert(id, sender);
        self.tx.send(line).await.map_err(|_| gone())?;
        match receiver.await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(object)) => Err(ApiError::from_rpc(object)),
            Err(_) => Err(gone()),
        }
    }
}

fn deliver(pending: &Pending, message: Value) {
    let Some(id) = message.get("id").and_then(Value::as_u64) else {
        return;
    };
    let Some(sender) = (pending.lock().ok()).and_then(|mut p| p.as_mut()?.remove(&id)) else {
        return;
    };
    let outcome = match (message.get("result"), message.get("error")) {
        (_, Some(error)) => Err(serde_json::from_value(error.clone())
            .unwrap_or_else(|_| ApiError::internal("The server sent a malformed error.").to_rpc())),
        (Some(result), None) => Ok(result.clone()),
        (None, None) => Err(ApiError::internal(
            "The server sent a response with neither result nor error.",
        )
        .to_rpc()),
    };
    let _ = sender.send(outcome);
}

impl Api for RpcClient {
    fn call(&self, call: Call) -> BoxFuture<'_, ApiResult<Value>> {
        Box::pin(async move {
            let mut params = call.params;
            call.meta.insert_into(&mut params);
            self.request(&call.method, params).await
        })
    }
}

/// Where the daemon listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    /// A Unix domain socket.
    #[cfg(unix)]
    Unix(PathBuf),
    /// A Windows named pipe, such as `\\.\pipe\dsegd-jeff`.
    #[cfg(windows)]
    Pipe(String),
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            #[cfg(unix)]
            Endpoint::Unix(path) => write!(f, "{}", path.display()),
            #[cfg(windows)]
            Endpoint::Pipe(name) => f.write_str(name),
        }
    }
}

impl Endpoint {
    /// The endpoint named by `text`: a socket path, or a pipe name on Windows.
    pub fn parse(text: &str) -> Endpoint {
        #[cfg(unix)]
        {
            Endpoint::Unix(PathBuf::from(text))
        }
        #[cfg(windows)]
        {
            if text.starts_with(r"\\.\pipe\") {
                Endpoint::Pipe(text.to_owned())
            } else {
                Endpoint::Pipe(format!(r"\\.\pipe\{text}"))
            }
        }
    }

    /// The per-user default: `$DSEG_ENDPOINT` if set; otherwise
    /// `$XDG_RUNTIME_DIR/dseg/dsegd.sock` or `~/.dseg/dsegd.sock` on Unix, and
    /// `\\.\pipe\dsegd-<user>` on Windows.
    pub fn default_for_user() -> Endpoint {
        if let Some(text) = std::env::var_os("DSEG_ENDPOINT") {
            return Endpoint::parse(&text.to_string_lossy());
        }
        #[cfg(unix)]
        {
            let dir = std::env::var_os("XDG_RUNTIME_DIR")
                .map(|d| PathBuf::from(d).join("dseg"))
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".dseg")))
                .unwrap_or_else(|| std::env::temp_dir().join("dseg"));
            Endpoint::Unix(dir.join("dsegd.sock"))
        }
        #[cfg(windows)]
        {
            let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
            Endpoint::Pipe(format!(r"\\.\pipe\dsegd-{user}"))
        }
    }

    /// Connects to a server listening here.
    pub async fn connect(&self) -> io::Result<RpcClient> {
        match self {
            #[cfg(unix)]
            Endpoint::Unix(path) => {
                let stream = tokio::net::UnixStream::connect(path).await?;
                let (r, w) = stream.into_split();
                Ok(RpcClient::new(r, w))
            }
            #[cfg(windows)]
            Endpoint::Pipe(name) => {
                use tokio::net::windows::named_pipe::ClientOptions;
                let pipe = ClientOptions::new().open(name)?;
                pipe_owner::check(&pipe, name)?;
                let (r, w) = tokio::io::split(pipe);
                Ok(RpcClient::new(r, w))
            }
        }
    }

    /// Serves `api` here until the task is cancelled or accepting fails. Each connection
    /// starts as an agent client named `client-<id>`.
    ///
    /// Fails with [`io::ErrorKind::AddrInUse`] if another server already answers here. A
    /// stale socket file left by a server that died is removed.
    pub async fn serve(&self, api: Arc<dyn Api>) -> io::Result<()> {
        self.serve_with(api, |_| {}, |_| {}).await
    }

    /// Like [`serve`](Self::serve), calling `came` with each new connection's client id
    /// before it can call anything, and `gone` with it so that the server can release what
    /// that client held: as soon as the peer disconnects, and again once the last call it
    /// made has finished. `gone` must tolerate repeats.
    pub async fn serve_with(
        &self,
        api: Arc<dyn Api>,
        came: impl Fn(u64) + Send + Sync + 'static,
        gone: impl Fn(u64) + Send + Sync + 'static,
    ) -> io::Result<()> {
        let gone = Arc::new(gone);
        match self {
            #[cfg(unix)]
            Endpoint::Unix(path) => {
                use std::os::unix::fs::PermissionsExt;
                // A directory made here holds only this user's socket, so it is made
                // private. One that already exists, such as /tmp or a project folder
                // named with --endpoint, belongs to someone else and keeps its permissions.
                if let Some(dir) = path.parent()
                    && !dir.as_os_str().is_empty()
                    && !dir.exists()
                {
                    std::fs::create_dir_all(dir)?;
                    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
                }
                if path.exists() {
                    if tokio::net::UnixStream::connect(path).await.is_ok() {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            format!("a debug server is already listening on {}", path.display()),
                        ));
                    }
                    std::fs::remove_file(path)?;
                }
                let listener = tokio::net::UnixListener::bind(path)?;
                loop {
                    let (stream, _) = listener.accept().await?;
                    let api = api.clone();
                    let gone = gone.clone();
                    let id = next_client_id();
                    came(id);
                    tokio::spawn(async move {
                        let (r, w) = stream.into_split();
                        let client = ClientInfo::new(id, format!("client-{id}"), ClientKind::Agent);
                        let closed = {
                            let gone = gone.clone();
                            move || gone(id)
                        };
                        if let Err(e) = serve_connection_with(api, r, w, client, closed).await {
                            tracing::debug!("connection {id} ended: {e}");
                        }
                        // Again once its last call has finished, in case that call
                        // registered the client again after it disconnected.
                        gone(id);
                    });
                }
            }
            #[cfg(windows)]
            Endpoint::Pipe(name) => {
                use tokio::net::windows::named_pipe::ServerOptions;
                let mut server = ServerOptions::new()
                    .first_pipe_instance(true)
                    .reject_remote_clients(true)
                    .create(name)
                    .map_err(|e| {
                        if e.kind() == io::ErrorKind::PermissionDenied {
                            io::Error::new(
                                io::ErrorKind::AddrInUse,
                                format!("a debug server is already listening on {name}"),
                            )
                        } else {
                            e
                        }
                    })?;
                loop {
                    server.connect().await?;
                    let connected = server;
                    server = ServerOptions::new()
                        .reject_remote_clients(true)
                        .create(name)?;
                    let api = api.clone();
                    let gone = gone.clone();
                    let id = next_client_id();
                    came(id);
                    tokio::spawn(async move {
                        let (r, w) = tokio::io::split(connected);
                        let client = ClientInfo::new(id, format!("client-{id}"), ClientKind::Agent);
                        let closed = {
                            let gone = gone.clone();
                            move || gone(id)
                        };
                        if let Err(e) = serve_connection_with(api, r, w, client, closed).await {
                            tracing::debug!("connection {id} ended: {e}");
                        }
                        // Again once its last call has finished, in case that call
                        // registered the client again after it disconnected.
                        gone(id);
                    });
                }
            }
        }
    }
}

/// Checks that a named pipe's server runs as the same Windows user as this process.
///
/// Pipe names are global: when the debug server is not running, another user's program
/// could create a pipe with its name first and receive what a client sends, or answer in
/// its place. `first_pipe_instance` only protects a server that is already listening.
#[cfg(windows)]
mod pipe_owner {
    use std::io;
    use std::os::windows::io::AsRawHandle;

    use tokio::net::windows::named_pipe::NamedPipeClient;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// Fails with `PermissionDenied` unless the server end of `pipe` belongs to this user.
    pub(super) fn check(pipe: &NamedPipeClient, name: &str) -> io::Result<()> {
        let mut pid = 0u32;
        // SAFETY: the handle is the open pipe's, and `pid` outlives the call.
        if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle() as HANDLE, &mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: OpenProcess takes no pointers; a null result is checked below.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        let theirs = token_user(process);
        // SAFETY: `process` was opened above and is closed once.
        unsafe { CloseHandle(process) };
        let theirs = theirs?;
        // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no closing.
        let ours = token_user(unsafe { GetCurrentProcess() })?;
        // SAFETY: both buffers hold a TOKEN_USER filled in by GetTokenInformation, whose
        // SID pointer points into the same buffer, and both outlive the call.
        let same = unsafe {
            let theirs = &*(theirs.as_ptr() as *const TOKEN_USER);
            let ours = &*(ours.as_ptr() as *const TOKEN_USER);
            EqualSid(theirs.User.Sid, ours.User.Sid) != 0
        };
        if same {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{name} is served by another user's program, not your debug server"),
            ))
        }
    }

    /// The `TOKEN_USER` of `process`, in a buffer aligned for it.
    fn token_user(process: HANDLE) -> io::Result<Vec<u64>> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: `token` outlives the call; a failure is checked.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0u32;
        // SAFETY: a null buffer of length 0 asks only for the size, written to `len`.
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len) };
        let mut buffer = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: `buffer` holds at least `len` bytes, aligned for TOKEN_USER.
        let ok = unsafe {
            GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), len, &mut len)
        };
        let error = io::Error::last_os_error();
        // SAFETY: `token` was opened above and is closed once.
        unsafe { CloseHandle(token) };
        if ok == 0 { Err(error) } else { Ok(buffer) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ApiExt, Router};
    use crate::handle::ProbeHandle;
    use crate::methods::probe::{ProbeInfo, ProbeList, Probes};

    fn api() -> Arc<dyn Api> {
        Arc::new(
            Router::new(()).route(|_: (), ctx: crate::Ctx, _: ProbeList| async move {
                Ok(Reply::new(
                    format!("1 probe, asked by {}.", ctx.client.label()),
                    Probes {
                        probes: vec![ProbeInfo {
                            probe: ProbeHandle::new("sim-1"),
                            name: "simulated probe".into(),
                            serial: "sim-1".into(),
                            kind: "sim".into(),
                            firmware: None,
                            vtref_v: Some(3.3),
                            capabilities: vec![],
                            session: None,
                            note: None,
                        }],
                    },
                ))
            }),
        )
    }

    fn pair() -> RpcClient {
        let (client_end, server_end) = tokio::io::duplex(1 << 16);
        let (sr, sw) = tokio::io::split(server_end);
        tokio::spawn(serve_connection(
            api(),
            sr,
            sw,
            ClientInfo::new(9, "client-9", ClientKind::Agent),
        ));
        let (cr, cw) = tokio::io::split(client_end);
        RpcClient::new(cr, cw)
    }

    #[tokio::test]
    async fn calls_round_trip_with_the_hello_identity() {
        let client = pair();
        let hello = client.hello("test-cli", ClientKind::Person).await.unwrap();
        assert_eq!(hello.client.id, 9);
        let anyone = Arc::new(ClientInfo::new(0, "ignored", ClientKind::Agent));
        let probes = client.invoke(anyone, ProbeList {}).await.unwrap();
        assert_eq!(probes.data.probes.len(), 1);
        assert!(
            probes.summary.contains("test-cli (person)"),
            "{}",
            probes.summary
        );
    }

    #[tokio::test]
    async fn errors_keep_their_kind_and_hint() {
        let client = pair();
        let e = client.request("core.hlat", json!({})).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::MethodNotFound);
        assert!(e.hint.unwrap().contains("core.halt"));
        let e = client
            .request("probe.list", json!({"bogus": 1}))
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidParams);
        assert!(e.message.contains("unknown field `bogus`"), "{}", e.message);
    }

    #[tokio::test]
    async fn calls_fail_at_once_after_the_server_closed_the_connection() {
        let (client_end, server_end) = tokio::io::duplex(1 << 16);
        let (cr, cw) = tokio::io::split(client_end);
        let client = RpcClient::new(cr, cw);
        drop(server_end);
        for _ in 0..3 {
            let asked = client.request("probe.list", json!({}));
            let answer = tokio::time::timeout(std::time::Duration::from_secs(5), asked).await;
            let e = answer.expect("the call does not wait forever").unwrap_err();
            assert_eq!(e.kind, ErrorKind::Transport, "{e}");
        }
    }

    #[tokio::test]
    async fn batches_and_notifications_follow_json_rpc() {
        let (client_end, server_end) = tokio::io::duplex(1 << 16);
        let (sr, sw) = tokio::io::split(server_end);
        tokio::spawn(serve_connection(
            api(),
            sr,
            sw,
            ClientInfo::new(1, "c", ClientKind::Agent),
        ));
        let (cr, mut cw) = tokio::io::split(client_end);
        let batch = json!([
            {"jsonrpc": "2.0", "id": 1, "method": "probe.list"},
            {"jsonrpc": "2.0", "method": "probe.list"},
            {"jsonrpc": "2.0", "id": 2, "method": "nope.nope"}
        ]);
        cw.write_all(format!("{batch}\nnot json\n").as_bytes())
            .await
            .unwrap();
        let mut lines = BufReader::new(cr).lines();
        let mut seen = Vec::new();
        for _ in 0..2 {
            seen.push(
                serde_json::from_str::<Value>(&lines.next_line().await.unwrap().unwrap()).unwrap(),
            );
        }
        let batch_reply = seen.iter().find(|v| v.is_array()).expect("a batch reply");
        assert_eq!(
            batch_reply.as_array().unwrap().len(),
            2,
            "the notification gets no reply"
        );
        let parse_error = seen.iter().find(|v| v.is_object()).unwrap();
        assert_eq!(parse_error["error"]["code"], -32700);
    }

    #[tokio::test]
    async fn a_panicking_handler_still_gets_an_answer() {
        let api: Arc<dyn Api> = Arc::new(Router::new(()).route(
            |_: (), _: crate::Ctx, _: ProbeList| async move {
                if std::hint::black_box(true) {
                    panic!("arithmetic overflow");
                }
                Ok(Reply::new("unreachable", Probes { probes: Vec::new() }))
            },
        ));
        let (client_end, server_end) = tokio::io::duplex(1 << 16);
        let (sr, sw) = tokio::io::split(server_end);
        tokio::spawn(serve_connection(
            api,
            sr,
            sw,
            ClientInfo::new(1, "c", ClientKind::Agent),
        ));
        let (cr, cw) = tokio::io::split(client_end);
        let client = RpcClient::new(cr, cw);
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.request("probe.list", json!({})),
        )
        .await
        .expect("the call must be answered, not left waiting");
        let e = answer.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Internal);
        assert!(e.message.contains("arithmetic overflow"), "{}", e.message);
    }

    #[tokio::test]
    async fn closing_is_reported_before_running_calls_finish() {
        let api: Arc<dyn Api> = Arc::new(Router::new(()).route(
            |_: (), _: crate::Ctx, _: ProbeList| async move {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                Ok(Reply::new("late", Probes { probes: Vec::new() }))
            },
        ));
        let (mut client_end, server_end) = tokio::io::duplex(1 << 16);
        let (sr, sw) = tokio::io::split(server_end);
        let (closed_tx, closed_rx) = oneshot::channel();
        tokio::spawn(serve_connection_with(
            api,
            sr,
            sw,
            ClientInfo::new(1, "c", ClientKind::Agent),
            move || {
                let _ = closed_tx.send(());
            },
        ));
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "probe.list"});
        client_end
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        drop(client_end);
        tokio::time::timeout(std::time::Duration::from_secs(5), closed_rx)
            .await
            .expect("the close is reported while the slow call still runs")
            .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serving_leaves_an_existing_directory_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("dseg-rpc-perm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let endpoint = Endpoint::Unix(dir.join("d.sock"));
        let server = tokio::spawn({
            let endpoint = endpoint.clone();
            async move { endpoint.serve(api()).await }
        });
        let client = loop {
            if let Ok(c) = endpoint.connect().await {
                break c;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        client.request("probe.list", json!({})).await.unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o755,
            "a directory the server did not make keeps its mode"
        );
        server.abort();

        // One it makes is private to the user.
        let fresh = dir.join("made");
        let endpoint = Endpoint::Unix(fresh.join("d.sock"));
        let server = tokio::spawn({
            let endpoint = endpoint.clone();
            async move { endpoint.serve(api()).await }
        });
        while endpoint.connect().await.is_err() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let mode = std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        server.abort();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_endpoint_serves_and_refuses_a_second_server() {
        let dir = std::env::temp_dir().join(format!("dseg-rpc-test-{}", std::process::id()));
        let endpoint = Endpoint::Unix(dir.join("d.sock"));
        let server = tokio::spawn({
            let endpoint = endpoint.clone();
            async move { endpoint.serve(api()).await }
        });
        let client = loop {
            if let Ok(c) = endpoint.connect().await {
                break c;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        let v = client.request("probe.list", json!({})).await.unwrap();
        assert_eq!(v["probes"][0]["probe"], "probe:sim-1");
        let second = endpoint.serve(api()).await.unwrap_err();
        assert_eq!(second.kind(), io::ErrorKind::AddrInUse);
        server.abort();
        let _ = std::fs::remove_dir_all(dir);
    }
}
