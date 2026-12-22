//! The [`Api`] trait every front end calls, and a [`Router`] that implements it from typed
//! handlers.
//!
//! The MCP server, the CLI and the socket transport all talk to an `Arc<dyn Api>`. The
//! debug server implements it in process; [`crate::rpc::RpcClient`] implements it over a
//! socket to a running daemon. Calls carry JSON so that one implementation serves every
//! transport; [`ApiExt::invoke`] adds the typed layer on top.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

use serde_json::{Map, Value};

use crate::client::ClientInfo;
use crate::error::{ApiError, ApiResult, ErrorKind};
use crate::handle::{ConfirmationHandle, SessionHandle};
use crate::method::Method;
use crate::tier::Tier;

/// A boxed, sendable future.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Per-call metadata, sent on the wire as a `_meta` object inside `params`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallMeta {
    /// Set on mutating calls so that a client which lost an answer can resend the call
    /// without it running twice, on the same connection or a new one. The server keeps
    /// answers for ten minutes by the client's name and kind (from `client.hello`) and the
    /// key, so keys must be unique, such as UUIDs. Reusing a key for a different call is
    /// an error.
    pub idempotency_key: Option<String>,
    /// A confirmation a person granted for this call, from a confirmation_required error.
    pub confirmation: Option<ConfirmationHandle>,
}

impl CallMeta {
    /// Name of the member of `params` that carries the metadata.
    pub const FIELD: &'static str = "_meta";

    /// Removes the `_meta` member from `params` and parses it.
    pub fn take_from(params: &mut Value) -> ApiResult<CallMeta> {
        let Some(object) = params.as_object_mut() else {
            return Ok(CallMeta::default());
        };
        let Some(meta) = object.remove(Self::FIELD) else {
            return Ok(CallMeta::default());
        };
        let bad = || {
            ApiError::invalid_params(
                "_meta must be an object with optional string members idempotency_key and confirmation",
            )
        };
        let meta = meta.as_object().ok_or_else(bad)?;
        let idempotency_key = match meta.get("idempotency_key") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => return Err(bad()),
        };
        let confirmation = match meta.get("confirmation") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.parse()?),
            Some(_) => return Err(bad()),
        };
        Ok(CallMeta {
            idempotency_key,
            confirmation,
        })
    }

    /// Puts the metadata back into `params` as `_meta`, if there is any.
    pub fn insert_into(&self, params: &mut Value) {
        if self.idempotency_key.is_none() && self.confirmation.is_none() {
            return;
        }
        let mut meta = Map::new();
        if let Some(key) = &self.idempotency_key {
            meta.insert("idempotency_key".into(), Value::String(key.clone()));
        }
        if let Some(c) = &self.confirmation {
            meta.insert("confirmation".into(), Value::String(c.to_string()));
        }
        if let Value::Object(object) = params {
            object.insert(Self::FIELD.into(), Value::Object(meta));
        }
    }
}

/// Says that a call's caller no longer wants its answer. Clones share one signal.
///
/// A call that waits for something, such as `core.run_until`, ends its wait early when it is
/// cancelled; other calls run to their end. Either way the call is still answered.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<CancelState>);

#[derive(Debug, Default)]
struct CancelState {
    cancelled: AtomicBool,
    waiting: Mutex<Vec<Waker>>,
}

impl Cancel {
    /// Cancels the call.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
        let waiting = std::mem::take(&mut *self.waiting());
        for waker in waiting {
            waker.wake();
        }
    }

    /// Whether the call was cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    /// Returns once the call is cancelled.
    pub async fn cancelled(&self) {
        std::future::poll_fn(|cx| {
            // Registered before checking, so that a cancel in between still wakes the task.
            let mut waiting = self.waiting();
            if !waiting.iter().any(|w| w.will_wake(cx.waker())) {
                waiting.push(cx.waker().clone());
            }
            drop(waiting);
            if self.is_cancelled() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, Vec<Waker>> {
        self.0.waiting.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// One call to the API.
#[derive(Clone, Debug)]
pub struct Call {
    /// Method name, such as "core.halt".
    pub method: String,
    /// Parameters, without `_meta`.
    pub params: Value,
    /// Who is calling.
    pub client: Arc<ClientInfo>,
    /// Per-call metadata.
    pub meta: CallMeta,
    /// For the caller to cancel the call with, from a clone it keeps.
    pub cancel: Cancel,
}

impl Call {
    /// A typed call to `M`.
    pub fn new<M: Method>(client: Arc<ClientInfo>, params: &M) -> ApiResult<Call> {
        let params = serde_json::to_value(params).map_err(|e| {
            ApiError::internal(format!(
                "parameters of {} failed to serialize: {e}",
                M::NAME
            ))
        })?;
        Ok(Call {
            method: M::NAME.to_owned(),
            params,
            client,
            meta: CallMeta::default(),
            cancel: Cancel::default(),
        })
    }

    /// A call to `method` with JSON `params`. A `_meta` member in `params` becomes
    /// [`Call::meta`].
    pub fn json(
        client: Arc<ClientInfo>,
        method: impl Into<String>,
        mut params: Value,
    ) -> ApiResult<Call> {
        if params.is_null() {
            params = Value::Object(Map::new());
        }
        let meta = CallMeta::take_from(&mut params)?;
        Ok(Call {
            method: method.into(),
            params,
            client,
            meta,
            cancel: Cancel::default(),
        })
    }
}

/// The API, as every front end sees it.
pub trait Api: Send + Sync + 'static {
    /// Runs one call and returns its result as JSON.
    fn call(&self, call: Call) -> BoxFuture<'_, ApiResult<Value>>;
}

impl<A: Api + ?Sized> Api for Arc<A> {
    fn call(&self, call: Call) -> BoxFuture<'_, ApiResult<Value>> {
        (**self).call(call)
    }
}

impl<A: Api + ?Sized> Api for Box<A> {
    fn call(&self, call: Call) -> BoxFuture<'_, ApiResult<Value>> {
        (**self).call(call)
    }
}

/// Typed calls on any [`Api`].
pub trait ApiExt: Api {
    /// Calls `M` with `params` and parses the result.
    fn invoke<M: Method>(
        &self,
        client: Arc<ClientInfo>,
        params: M,
    ) -> impl Future<Output = ApiResult<M::Output>> + Send + '_ {
        async move {
            let call = Call::new(client, &params)?;
            let value = self.call(call).await?;
            serde_json::from_value(value).map_err(|e| {
                ApiError::internal(format!(
                    "the answer to {} does not match its schema: {e}",
                    M::NAME
                ))
            })
        }
    }
}

impl<A: Api + ?Sized> ApiExt for A {}

/// What a handler knows about its call besides the parameters.
#[derive(Clone, Debug)]
pub struct Ctx {
    /// Who is calling.
    pub client: Arc<ClientInfo>,
    /// Per-call metadata.
    pub meta: CallMeta,
    /// Whether the caller still wants the answer. Handlers that wait for long watch it.
    pub cancel: Cancel,
}

/// A call as hooks see it: after the parameters parsed, before or after the handler ran.
#[derive(Debug)]
pub struct CallInfo<'a> {
    /// Method name.
    pub method: &'static str,
    /// Tier of this call, after any raise for its parameters.
    pub tier: Tier,
    /// Who is calling, and the call's metadata.
    pub ctx: &'a Ctx,
    /// Parameters as sent.
    pub params: &'a Value,
    /// The session whose control [`Hooks::before`] took or renewed for the call, for
    /// [`Hooks::after`] to end the call there. The parameters may not name the session, and
    /// what they mean can change while the call runs, as sessions open and close.
    pub session: std::sync::OnceLock<SessionHandle>,
}

/// Checks and records around every call a [`Router`] runs: policy, leases, the journal.
pub trait Hooks<S>: Send + Sync + 'static {
    /// Runs before the handler. An error stops the call and becomes its answer.
    fn before<'a>(&'a self, state: &'a S, call: &'a CallInfo<'a>) -> BoxFuture<'a, ApiResult<()>> {
        let _ = (state, call);
        Box::pin(async { Ok(()) })
    }

    /// Runs after the handler with its outcome, and also after a refusal by
    /// [`before`](Self::before), with that error as the outcome.
    fn after<'a>(
        &'a self,
        state: &'a S,
        call: &'a CallInfo<'a>,
        outcome: &'a ApiResult<Value>,
    ) -> BoxFuture<'a, ()> {
        let _ = (state, call, outcome);
        Box::pin(async {})
    }
}

/// Hooks that do nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoHooks;

impl<S> Hooks<S> for NoHooks {}

type RouteFn<S> = Arc<
    dyn Fn(S, Arc<dyn Hooks<S>>, Ctx, Value) -> BoxFuture<'static, ApiResult<Value>> + Send + Sync,
>;

/// An [`Api`] built from one typed handler per method.
///
/// It parses parameters against each method's type, so handlers never see malformed input,
/// and turns parse failures into `invalid_params` errors that name the field.
pub struct Router<S> {
    state: S,
    hooks: Arc<dyn Hooks<S>>,
    routes: HashMap<&'static str, RouteFn<S>>,
}

impl<S> std::fmt::Debug for Router<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut methods: Vec<_> = self.routes.keys().collect();
        methods.sort();
        f.debug_struct("Router")
            .field("methods", &methods)
            .finish_non_exhaustive()
    }
}

impl<S: Clone + Send + Sync + 'static> Router<S> {
    /// A router with no methods, handing `state` to every handler.
    pub fn new(state: S) -> Self {
        Router {
            state,
            hooks: Arc::new(NoHooks),
            routes: HashMap::new(),
        }
    }

    /// Sets the hooks run around every call.
    pub fn hooks(mut self, hooks: impl Hooks<S>) -> Self {
        self.hooks = Arc::new(hooks);
        self
    }

    /// The state handed to handlers.
    pub fn state(&self) -> &S {
        &self.state
    }

    /// Adds the handler for `M`.
    pub fn route<M, F, Fut>(mut self, handler: F) -> Self
    where
        M: Method,
        F: Fn(S, Ctx, M) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ApiResult<M::Output>> + Send + 'static,
    {
        let handler = Arc::new(handler);
        let route: RouteFn<S> = Arc::new(
            move |state: S, hooks: Arc<dyn Hooks<S>>, ctx: Ctx, params: Value| {
                let handler = handler.clone();
                Box::pin(async move {
                    let typed: M = parse_params::<M>(&params)?;
                    let info = CallInfo {
                        method: M::NAME,
                        tier: typed.tier(),
                        ctx: &ctx,
                        params: &params,
                        session: std::sync::OnceLock::new(),
                    };
                    if let Err(refusal) = hooks.before(&state, &info).await {
                        let outcome = Err(refusal);
                        hooks.after(&state, &info, &outcome).await;
                        return outcome;
                    }
                    let outcome = match handler(state.clone(), ctx.clone(), typed).await {
                        Ok(output) => serde_json::to_value(output).map_err(|e| {
                            ApiError::internal(format!(
                                "the answer to {} failed to serialize: {e}",
                                M::NAME
                            ))
                        }),
                        Err(e) => Err(e),
                    };
                    hooks.after(&state, &info, &outcome).await;
                    outcome
                })
            },
        );
        self.routes.insert(M::NAME, route);
        self
    }

    /// Names of the methods this router serves, sorted.
    pub fn methods(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = self.routes.keys().copied().collect();
        names.sort_unstable();
        names
    }
}

impl<S: Clone + Send + Sync + 'static> Api for Router<S> {
    fn call(&self, call: Call) -> BoxFuture<'_, ApiResult<Value>> {
        let Some(route) = self.routes.get(call.method.as_str()).cloned() else {
            return Box::pin(std::future::ready(Err(method_not_found(&call.method))));
        };
        let mut params = call.params;
        if params.is_null() {
            params = Value::Object(Map::new());
        }
        let meta = match CallMeta::take_from(&mut params) {
            Ok(m) if m == CallMeta::default() => call.meta,
            Ok(m) => m,
            Err(e) => return Box::pin(std::future::ready(Err(e))),
        };
        let ctx = Ctx {
            client: call.client,
            meta,
            cancel: call.cancel,
        };
        route(self.state.clone(), self.hooks.clone(), ctx, params)
    }
}

/// Parses `params` as the parameters of `M`, with an error a caller can act on.
pub fn parse_params<M: Method>(params: &Value) -> ApiResult<M> {
    serde_json::from_value(params.clone()).map_err(|e| {
        ApiError::invalid_params(format!("Invalid parameters for {}: {e}.", M::NAME))
            .hint(format!(
                "Check the parameter names and types against the schema of {}; api.describe lists every method.",
                M::NAME
            ))
    })
}

/// The error for an unknown method, suggesting the closest names.
pub fn method_not_found(name: &str) -> ApiError {
    let mut close: Vec<&str> = crate::registry::METHODS
        .iter()
        .map(|m| m.name)
        .filter(|candidate| similar(name, candidate))
        .collect();
    close.truncate(3);
    let mut e = ApiError::new(
        ErrorKind::MethodNotFound,
        format!("There is no method named {name:?}."),
    );
    e = if close.is_empty() {
        e.hint("Call api.describe for the list of methods.")
    } else {
        e.hint(format!("Did you mean {}?", close.join(" or ")))
    };
    e
}

fn similar(a: &str, b: &str) -> bool {
    let (a_ns, a_name) = a.split_once('.').unwrap_or(("", a));
    let (b_ns, b_name) = b.split_once('.').unwrap_or(("", b));
    a_name == b_name
        || (a_ns == b_ns && edit_distance(a_name, b_name) <= 2)
        || edit_distance(a, b) <= 2
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut current = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != *cb);
            current.push(
                (previous[j] + cost)
                    .min(previous[j + 1] + 1)
                    .min(current[j] + 1),
            );
        }
        previous = current;
    }
    previous[b.len()]
}
