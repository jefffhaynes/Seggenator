//! Confirmations: an irreversible action waits for a person to approve that exact call.
//!
//! The first attempt fails with `confirmation_required` and a `cfm:N` handle. A person
//! grants it (`dseg confirm cfm:N`, an app, or an MCP elicitation answered by the person),
//! and the caller repeats the identical call with `"_meta": {"confirmation": "cfm:N"}`.
//! A grant is good for that one call, with those parameters, for a few minutes.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use dseg_api::api::Ctx;
use dseg_api::client::ClientKind;
use dseg_api::error::{ApiError, ErrorKind};
use dseg_api::handle::{ConfirmationHandle, SessionHandle};
use dseg_api::methods::confirm::{ConfirmDecision, ConfirmationRequest};
use dseg_api::tier::Tier;
use serde_json::Value;

struct Pending {
    handle: ConfirmationHandle,
    method: String,
    params: Value,
    session: Option<SessionHandle>,
    tier: Tier,
    prompt: String,
    requested_by: u64,
    created: Instant,
    decided: Option<bool>,
    used: bool,
}

pub(crate) struct Confirmations {
    pending: Mutex<BTreeMap<u32, Pending>>,
    next: Mutex<u32>,
    ttl: Duration,
}

/// Parameters as compared between the request and the confirmed retry.
fn comparable(params: &Value) -> Value {
    match params {
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(k, _)| k.as_str() != "_meta")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        other => other.clone(),
    }
}

impl Confirmations {
    pub fn new(ttl: Duration) -> Self {
        Self {
            pending: Mutex::new(BTreeMap::new()),
            next: Mutex::new(1),
            ttl,
        }
    }

    fn request(p: &Pending, ttl: Duration) -> ConfirmationRequest {
        ConfirmationRequest {
            confirmation: p.handle,
            prompt: p.prompt.clone(),
            method: p.method.clone(),
            tier: p.tier,
            session: p.session,
            expires_in_s: ttl.saturating_sub(p.created.elapsed()).as_secs() as u32,
        }
    }

    fn required(request: ConfirmationRequest) -> ApiError {
        let handle = request.confirmation;
        ApiError::new(
            ErrorKind::ConfirmationRequired,
            format!("this needs a person's confirmation: {}", request.prompt),
        )
        .hint(format!(
            "Ask the person to approve it: they run `dseg confirm {handle}` in a terminal or approve it in an app. Then repeat this exact call with \"_meta\": {{\"confirmation\": \"{handle}\"}}. Only a person can grant it."
        ))
        .details(serde_json::to_value(request).unwrap_or(Value::Null))
    }

    /// Lets the call through if `ctx` carries a granted confirmation for exactly this
    /// call; otherwise records a request and fails with `confirmation_required`.
    pub fn check(
        &self,
        ctx: &Ctx,
        method: &str,
        tier: Tier,
        session: Option<SessionHandle>,
        params: &Value,
        prompt: String,
    ) -> Result<(), ApiError> {
        let params = comparable(params);
        let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
        pending.retain(|_, p| {
            p.created.elapsed() < self.ttl
                || (p.decided == Some(true) && !p.used && p.created.elapsed() < self.ttl * 2)
        });
        if let Some(handle) = ctx.meta.confirmation {
            let Some(p) = pending.get_mut(&handle.0) else {
                return Err(ApiError::invalid_params(format!(
                    "{handle} is unknown or expired; repeat the call without it to ask again"
                )));
            };
            if p.method != method || p.params != params {
                return Err(ApiError::invalid_params(format!(
                    "{handle} was asked for a different call ({}); repeat that call exactly, or this one without the confirmation to ask again",
                    p.method
                )));
            }
            match p.decided {
                Some(true) if !p.used => {
                    p.used = true;
                    return Ok(());
                }
                Some(true) => {
                    return Err(ApiError::invalid_params(format!(
                        "{handle} was already used; each confirmation covers one call"
                    )));
                }
                Some(false) => {
                    return Err(ApiError::new(
                        ErrorKind::PolicyDenied,
                        format!("the person refused {handle}: {}", p.prompt),
                    )
                    .hint("Do not retry this; ask the person what they want instead."));
                }
                None => return Err(Self::required(Self::request(p, self.ttl))),
            }
        }
        // The same caller repeating the same call reuses its open request.
        if let Some(p) = pending.values().find(|p| {
            p.decided.is_none()
                && p.method == method
                && p.params == params
                && p.requested_by == ctx.client.id
        }) {
            return Err(Self::required(Self::request(p, self.ttl)));
        }
        let id = {
            let mut next = self.next.lock().unwrap_or_else(|p| p.into_inner());
            let id = *next;
            *next += 1;
            id
        };
        let p = Pending {
            handle: ConfirmationHandle(id),
            method: method.to_owned(),
            params,
            session,
            tier,
            prompt,
            requested_by: ctx.client.id,
            created: Instant::now(),
            decided: None,
            used: false,
        };
        let request = Self::request(&p, self.ttl);
        pending.insert(id, p);
        Err(Self::required(request))
    }

    /// A person's decision on a pending confirmation.
    pub fn decide(
        &self,
        ctx: &Ctx,
        handle: ConfirmationHandle,
        grant: bool,
    ) -> Result<ConfirmDecision, ApiError> {
        if ctx.client.kind != ClientKind::Person {
            return Err(ApiError::new(
                ErrorKind::PolicyDenied,
                format!("only a person can decide {handle}, and this client identified as {}", ctx.client.label()),
            )
            .hint(format!("Ask the person to run `dseg confirm {handle}`, then repeat your call with the confirmation.")));
        }
        let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
        let Some(p) = pending.get_mut(&handle.0) else {
            return Err(ApiError::not_found(format!(
                "{handle} is unknown or expired"
            )));
        };
        if p.created.elapsed() >= self.ttl {
            return Err(ApiError::not_found(format!(
                "{handle} expired; the caller must ask again"
            )));
        }
        if p.decided.is_some() {
            return Err(ApiError::invalid_params(format!(
                "{handle} was already decided"
            )));
        }
        p.decided = Some(grant);
        Ok(ConfirmDecision {
            confirmation: handle,
            granted: grant,
            method: p.method.clone(),
            params: p.params.clone(),
        })
    }

    /// Requests waiting for a person.
    pub fn list(&self) -> Vec<ConfirmationRequest> {
        let pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
        pending
            .values()
            .filter(|p| p.decided.is_none() && p.created.elapsed() < self.ttl)
            .map(|p| Self::request(p, self.ttl))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dseg_api::api::CallMeta;
    use dseg_api::client::ClientInfo;
    use serde_json::json;
    use std::sync::Arc;

    fn ctx(kind: ClientKind, confirmation: Option<ConfirmationHandle>) -> Ctx {
        Ctx {
            cancel: Default::default(),
            client: Arc::new(ClientInfo::new(
                if kind == ClientKind::Person { 2 } else { 1 },
                "c",
                kind,
            )),
            meta: CallMeta {
                idempotency_key: None,
                confirmation,
            },
        }
    }

    #[test]
    fn a_grant_covers_one_identical_call() {
        let c = Confirmations::new(Duration::from_secs(60));
        let params = json!({"address": "0x1fffc000", "hex": "00"});
        let agent = ctx(ClientKind::Agent, None);
        let e = c
            .check(
                &agent,
                "mem.write",
                Tier::Irreversible,
                None,
                &params,
                "lock it".into(),
            )
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::ConfirmationRequired);
        let request: ConfirmationRequest = serde_json::from_value(e.details.unwrap()).unwrap();
        let handle = request.confirmation;
        assert_eq!(c.list().len(), 1);

        // Agents cannot grant; people can.
        assert!(c.decide(&agent, handle, true).is_err());
        c.decide(&ctx(ClientKind::Person, None), handle, true)
            .unwrap();
        assert!(c.list().is_empty());

        let with = ctx(ClientKind::Agent, Some(handle));
        let other = json!({"address": "0x1fffc000", "hex": "ff"});
        assert!(
            c.check(
                &with,
                "mem.write",
                Tier::Irreversible,
                None,
                &other,
                "x".into()
            )
            .is_err()
        );
        c.check(
            &with,
            "mem.write",
            Tier::Irreversible,
            None,
            &params,
            "x".into(),
        )
        .unwrap();
        let again = c.check(
            &with,
            "mem.write",
            Tier::Irreversible,
            None,
            &params,
            "x".into(),
        );
        assert!(again.unwrap_err().message.contains("already used"));
    }

    #[test]
    fn refusals_stop_the_call() {
        let c = Confirmations::new(Duration::from_secs(60));
        let agent = ctx(ClientKind::Agent, None);
        let e = c
            .check(
                &agent,
                "flash.program",
                Tier::Irreversible,
                None,
                &json!({}),
                "p".into(),
            )
            .unwrap_err();
        let request: ConfirmationRequest = serde_json::from_value(e.details.unwrap()).unwrap();
        c.decide(&ctx(ClientKind::Person, None), request.confirmation, false)
            .unwrap();
        let e = c
            .check(
                &ctx(ClientKind::Agent, Some(request.confirmation)),
                "flash.program",
                Tier::Irreversible,
                None,
                &json!({}),
                "p".into(),
            )
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::PolicyDenied);
    }
}
