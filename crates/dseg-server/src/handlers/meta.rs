//! Methods about the API and the server rather than the target: api.*, client.*,
//! events.*, job.*, record.*, lease.*, confirm.*, resource.* and server.*.

use std::time::Duration;

use dseg_api::api::Ctx;
use dseg_api::client::ClientKind;
use dseg_api::error::{ApiError, ApiResult, ErrorKind};
use dseg_api::methods::api::{
    ApiDescribe, ClientHello, Description, Hello, MethodSummary, TierPolicy,
};
use dseg_api::methods::confirm::{
    ConfirmDecision, ConfirmGrant, ConfirmList, PendingConfirmations,
};
use dseg_api::methods::events::{EventsWait, Waited};
use dseg_api::methods::job::{JobCancel, JobInfo, JobState, JobStatus, JobWait};
use dseg_api::methods::lease::{LeaseInfo, LeaseRelease, LeaseStatus, LeaseTake};
use dseg_api::methods::record::{RecordQuery, Records};
use dseg_api::methods::resource::{ResourceRead, ResourceSlice};
use dseg_api::methods::server::{ServerStop, ServerStopping};
use dseg_api::reply::{Next, Reply, ResourceRef};
use dseg_api::tier::Tier;
use dseg_api::uri::ResourceUri;
use dseg_api::{API_VERSION, registry};
use serde_json::{Value, json};

use crate::shared::Shared;

/// Longest events.wait or job.wait may block.
const MAX_WAIT_MS: u32 = 60_000;

fn for_you(tier: Tier, kind: ClientKind, shared: &Shared) -> String {
    let person = kind == ClientKind::Person;
    match tier {
        Tier::Observe => "Allowed at any time, even while another client controls the session.".into(),
        Tier::Control => {
            if person {
                "Allowed; you take control of a session from an agent or app whenever you act.".into()
            } else {
                format!(
                    "Allowed while you control the session. You get control by making a control call when nobody else has used it for {} s; a person can take it from you.",
                    shared.config.lease_idle.as_secs()
                )
            }
        }
        Tier::Write => {
            if shared.config.confirm_writes && !person {
                "Each call waits for a person's confirmation: the call fails with confirmation_required and a cfm handle; the person approves it and you repeat the call with it.".into()
            } else {
                "Allowed while you control the session, and journaled. Writes that touch protected ranges (option bytes, bootloaders) need a person's confirmation.".into()
            }
        }
        Tier::Irreversible => "Every call waits for a person's confirmation, whoever makes it: the call fails with confirmation_required and a cfm handle; the person approves it and you repeat the call with it.".into(),
    }
}

pub(crate) async fn describe(
    shared: Shared,
    ctx: Ctx,
    p: ApiDescribe,
) -> ApiResult<Reply<Description>> {
    let methods: Vec<MethodSummary> = registry::METHODS
        .iter()
        .filter(|m| p.namespace.as_deref().is_none_or(|ns| m.namespace() == ns))
        .map(|m| MethodSummary {
            name: m.name.into(),
            tier: m.tier,
            summary: m.summary.into(),
        })
        .collect();
    if methods.is_empty()
        && let Some(ns) = &p.namespace
    {
        let mut namespaces: Vec<&str> = registry::METHODS.iter().map(|m| m.namespace()).collect();
        namespaces.dedup();
        return Err(ApiError::invalid_params(format!(
            "there is no namespace {ns:?}; the namespaces are {}",
            namespaces.join(", ")
        )));
    }
    let tiers = Tier::ALL
        .iter()
        .map(|t| TierPolicy {
            tier: *t,
            meaning: t.meaning().into(),
            for_you: for_you(*t, ctx.client.kind, &shared),
        })
        .collect();
    let sessions = shared.sessions();
    let summary = format!(
        "{} speaks dseg API {API_VERSION}: {} method{}{}. {}",
        shared.config.name,
        methods.len(),
        if methods.len() == 1 { "" } else { "s" },
        p.namespace
            .as_ref()
            .map_or(String::new(), |ns| format!(" in {ns}")),
        match sessions.len() {
            0 => "No session is open.".to_owned(),
            1 => format!("{} is open.", sessions[0].handle),
            n => format!("{n} sessions are open."),
        }
    );
    let next = if sessions.is_empty() {
        Next::new(
            "probe.list",
            json!({}),
            "See the plugged-in probes, then open a session.",
        )
    } else {
        Next::new(
            "session.list",
            json!({}),
            "See the open sessions and their state.",
        )
    };
    Ok(Reply::new(
        summary,
        Description {
            api_version: API_VERSION.into(),
            server: shared.config.name.clone(),
            outdated: (shared.config.process.as_ref())
                .and_then(|p| p.program.as_ref())
                .is_some_and(crate::ProgramFile::replaced),
            client: (*ctx.client).clone(),
            methods,
            tiers,
        },
    )
    .next(next))
}

pub(crate) async fn hello(_shared: Shared, ctx: Ctx, p: ClientHello) -> ApiResult<Reply<Hello>> {
    let _ = p;
    Ok(Reply::new(
        format!("You are {}, client {}.", ctx.client.label(), ctx.client.id),
        Hello {
            client: (*ctx.client).clone(),
            api_version: API_VERSION.into(),
        },
    ))
}

pub(crate) async fn wait(shared: Shared, _ctx: Ctx, p: EventsWait) -> ApiResult<Reply<Waited>> {
    let ses = match p.session {
        Some(h) => Some(shared.session(Some(h))?),
        None => None,
    };
    let after = p.after.unwrap_or_else(|| shared.events.latest());
    let timeout = Duration::from_millis(u64::from(p.timeout_ms.min(MAX_WAIT_MS)));
    let event = shared
        .events
        .wait(after, p.session, &p.kinds, timeout)
        .await;
    let latest = shared.events.latest();
    let summary = match &event {
        Some(e) => {
            let s = e.summary.clone();
            let mut c = s.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
                + "."
        }
        None => format!("No matching event within {} ms.", timeout.as_millis()),
    };
    let state_of = ses.or_else(|| {
        event
            .as_ref()
            .and_then(|e| e.session)
            .and_then(|h| shared.find_session(h))
    });
    let mut reply = Reply::new(
        summary,
        Waited {
            timed_out: event.is_none(),
            event,
            latest,
        },
    )
    .with_state(state_of.map(|s| s.state()));
    let mut params = json!({"after": latest, "timeout_ms": p.timeout_ms});
    if let Some(h) = p.session {
        params["session"] = json!(h);
    }
    if !p.kinds.is_empty() {
        params["kinds"] = json!(p.kinds);
    }
    reply = reply.next(Next::new("events.wait", params, "Wait for the next one."));
    Ok(reply)
}

fn job_summary(info: &JobInfo) -> String {
    let what = format!("{} ({})", info.job, info.kind);
    match info.job_state {
        JobState::Running => match &info.progress {
            Some(p) => format!(
                "{what} is running: {} {:.0}% after {:.1} s.",
                p.stage,
                p.fraction * 100.0,
                info.elapsed_ms as f64 / 1000.0
            ),
            None => format!(
                "{what} is running, for {:.1} s so far.",
                info.elapsed_ms as f64 / 1000.0
            ),
        },
        JobState::Done => format!(
            "{what} finished in {:.1} s.",
            info.elapsed_ms as f64 / 1000.0
        ),
        JobState::Failed => format!(
            "{what} failed: {}",
            info.error
                .as_ref()
                .map_or("unknown error", |e| e.message.as_str())
        ),
        JobState::Cancelled => format!("{what} was cancelled."),
    }
}

fn job_reply(shared: &Shared, info: JobInfo) -> Reply<JobInfo> {
    let state = info
        .session
        .and_then(|h| shared.find_session(h))
        .map(|s| s.state());
    let running = info.job_state == JobState::Running;
    let job = info.job;
    let mut reply = Reply::new(job_summary(&info), info).with_state(state);
    if running {
        reply = reply.next(Next::new(
            "job.wait",
            json!({"job": job}),
            "Wait for it to finish.",
        ));
    }
    reply
}

pub(crate) async fn job_status(
    shared: Shared,
    _ctx: Ctx,
    p: JobStatus,
) -> ApiResult<Reply<JobInfo>> {
    let job = shared.jobs.get(p.job)?;
    Ok(job_reply(&shared, job.info()))
}

pub(crate) async fn job_wait(shared: Shared, _ctx: Ctx, p: JobWait) -> ApiResult<Reply<JobInfo>> {
    let job = shared.jobs.get(p.job)?;
    let info = job
        .wait(Duration::from_millis(u64::from(
            p.timeout_ms.min(MAX_WAIT_MS),
        )))
        .await;
    Ok(job_reply(&shared, info))
}

pub(crate) async fn job_cancel(
    shared: Shared,
    _ctx: Ctx,
    p: JobCancel,
) -> ApiResult<Reply<JobInfo>> {
    let job = shared.jobs.get(p.job)?;
    job.cancel();
    Ok(job_reply(&shared, job.info()))
}

pub(crate) async fn record(shared: Shared, _ctx: Ctx, p: RecordQuery) -> ApiResult<Reply<Records>> {
    if let Some(h) = p.session {
        shared.session(Some(h))?;
    }
    let (entries, more) = shared.journal.query(&p, p.session);
    let summary = match (entries.len(), more) {
        (0, _) => "No journal entries match.".to_owned(),
        (n, false) => format!(
            "{n} journal entr{} match.",
            if n == 1 { "y" } else { "ies" }
        ),
        (n, true) => format!("The newest {n} matching journal entries; older ones match too."),
    };
    Ok(Reply::new(summary, Records { entries, more }))
}

fn lease_summary(info: &LeaseInfo) -> String {
    match (&info.holder, info.yours) {
        (None, _) => format!("Nobody controls {}.", info.session),
        (Some(_), true) => format!("You control {}.", info.session),
        (Some(h), false) => match info.idle_s {
            Some(idle) => format!("{} controls {}, idle for {idle:.0} s.", h, info.session),
            None => format!("{} controls {} and is busy with a call.", h, info.session),
        },
    }
}

pub(crate) async fn lease_status(
    shared: Shared,
    ctx: Ctx,
    p: LeaseStatus,
) -> ApiResult<Reply<LeaseInfo>> {
    let ses = shared.session(p.session)?;
    let info = ses.lease_info(&ctx.client);
    Ok(Reply::new(lease_summary(&info), info).with_state(ses.state()))
}

pub(crate) async fn lease_release(
    shared: Shared,
    ctx: Ctx,
    p: LeaseRelease,
) -> ApiResult<Reply<LeaseInfo>> {
    let ses = shared.session(p.session)?;
    if ses.release(ctx.client.id) {
        shared.events.push(
            Some(ses.handle),
            dseg_api::methods::events::EventKind::Lease,
            format!("{} released control of {}", ctx.client.label(), ses.handle),
            Value::Null,
        );
    }
    let info = ses.lease_info(&ctx.client);
    Ok(Reply::new(lease_summary(&info), info).with_state(ses.state()))
}

pub(crate) async fn lease_take(
    shared: Shared,
    ctx: Ctx,
    p: LeaseTake,
) -> ApiResult<Reply<LeaseInfo>> {
    let ses = shared.session(p.session)?;
    if let Some(change) = ses.claim(&ctx.client, shared.config.lease_idle, false)? {
        shared.events.push(
            Some(ses.handle),
            dseg_api::methods::events::EventKind::Lease,
            change,
            json!({"holder": ctx.client.label()}),
        );
    }
    let info = ses.lease_info(&ctx.client);
    Ok(Reply::new(lease_summary(&info), info).with_state(ses.state()))
}

pub(crate) async fn confirm_grant(
    shared: Shared,
    ctx: Ctx,
    p: ConfirmGrant,
) -> ApiResult<Reply<ConfirmDecision>> {
    let decision = shared.confirms.decide(&ctx, p.confirmation, !p.refuse)?;
    let summary = if decision.granted {
        format!(
            "Granted {}: {} may now run once, when its caller repeats the call with the confirmation.",
            decision.confirmation, decision.method
        )
    } else {
        format!(
            "Refused {}: {} will not run.",
            decision.confirmation, decision.method
        )
    };
    Ok(Reply::new(summary, decision))
}

pub(crate) async fn confirm_list(
    shared: Shared,
    _ctx: Ctx,
    _p: ConfirmList,
) -> ApiResult<Reply<PendingConfirmations>> {
    let pending = shared.confirms.list();
    let summary = match pending.len() {
        0 => "No confirmations are waiting.".to_owned(),
        n => format!(
            "{n} confirmation{} waiting for a person: {}",
            if n == 1 { " is" } else { "s are" },
            pending
                .iter()
                .map(|c| format!("{} ({})", c.confirmation, c.prompt))
                .collect::<Vec<_>>()
                .join("; ")
        ),
    };
    Ok(Reply::new(summary, PendingConfirmations { pending }))
}

/// Largest memory slice one resource read returns.
const MEMORY_SLICE: u32 = 64 * 1024;

pub(crate) async fn resource_read(
    shared: Shared,
    ctx: Ctx,
    p: ResourceRead,
) -> ApiResult<Reply<ResourceSlice>> {
    let uri: ResourceUri = p.uri.parse()?;
    let session = Some(uri.session());
    let json_text = |v: &Value| serde_json::to_string_pretty(v).unwrap_or_default();
    let (mime, text, more): (&str, String, Option<ResourceRef>) = match &uri {
        ResourceUri::Status { .. } => {
            let r = super::session::status(
                shared.clone(),
                ctx.clone(),
                dseg_api::methods::session::SessionStatus { session },
            )
            .await?;
            (
                "application/json",
                json_text(&serde_json::to_value(r).unwrap_or_default()),
                None,
            )
        }
        ResourceUri::Chip { .. } => {
            let r = super::session::chip(
                shared.clone(),
                ctx.clone(),
                dseg_api::methods::chip::ChipInfo { session },
            )
            .await?;
            (
                "application/json",
                json_text(&serde_json::to_value(r).unwrap_or_default()),
                None,
            )
        }
        ResourceUri::Memory { address, len, .. } => {
            let ses = shared.session(session)?;
            let n = (*len).min(MEMORY_SLICE);
            let bytes = ses
                .engine
                .read_memory(address.0, n as usize)
                .await
                .map_err(crate::convert::engine_error)?;
            let more = (*len > n).then(|| ResourceRef {
                uri: ResourceUri::Memory {
                    session: ses.handle,
                    address: dseg_api::Addr(address.0 + u64::from(n)),
                    len: len - n,
                }
                .to_string(),
                description: format!("The remaining {} bytes.", len - n),
                size: Some(u64::from(len - n)),
            });
            ("text/plain", super::mem::dump(address.0, &bytes), more)
        }
        ResourceUri::Rtt {
            cursor, channel, ..
        } => {
            let r = super::rtt::read(
                shared.clone(),
                ctx.clone(),
                dseg_api::methods::rtt::RttRead {
                    session,
                    channel: *channel,
                    cursor: Some(cursor.unwrap_or(0)),
                    filter: None,
                    max_lines: 1000,
                    max_bytes: 64 * 1024,
                    wait_ms: 0,
                },
            )
            .await?;
            let mut text = String::new();
            for line in &r.data.lines {
                text.push_str(&serde_json::to_string(line).unwrap_or_default());
                text.push('\n');
            }
            let more = r.data.more.then(|| ResourceRef {
                uri: ResourceUri::Rtt {
                    session: uri.session(),
                    cursor: Some(r.data.next_cursor),
                    channel: *channel,
                }
                .to_string(),
                description: "The lines after these.".into(),
                size: None,
            });
            ("application/json", text, more)
        }
        ResourceUri::Symbols { query, .. } => {
            let r = super::sym::lookup(
                shared.clone(),
                ctx.clone(),
                dseg_api::methods::sym::SymLookup {
                    session,
                    query: query.clone().unwrap_or_else(|| "*".into()),
                    limit: 100,
                },
            )
            .await?;
            (
                "application/json",
                json_text(&serde_json::to_value(&r.data).unwrap_or_default()),
                None,
            )
        }
        ResourceUri::Record { since, .. } => {
            let q = RecordQuery {
                session,
                since: since.clone(),
                client: None,
                method: None,
                text: None,
                changes_only: false,
                errors_only: false,
                limit: 500,
            };
            let (entries, _) = shared.journal.query(&q, session);
            let mut text = String::new();
            for e in &entries {
                text.push_str(&serde_json::to_string(e).unwrap_or_default());
                text.push('\n');
            }
            ("application/json", text, None)
        }
    };
    let ses = shared.find_session(uri.session());
    Ok(Reply::new(
        format!("{} ({} bytes).", p.uri, text.len()),
        ResourceSlice {
            uri: p.uri.clone(),
            mime_type: mime.into(),
            text,
            more,
        },
    )
    .with_state(ses.map(|s| s.state())))
}

pub(crate) async fn stop(
    shared: Shared,
    ctx: Ctx,
    p: ServerStop,
) -> ApiResult<Reply<ServerStopping>> {
    let Some(process) = &shared.config.process else {
        return Err(ApiError::unsupported(format!(
            "{} is part of the program that uses it, so it has no process of its own to stop",
            shared.config.name
        ))
        .hint("Close that program instead."));
    };
    if p.force && ctx.client.kind != ClientKind::Person {
        return Err(ApiError::new(
            ErrorKind::PolicyDenied,
            "only a person may stop the debug server while others use it",
        )
        .hint("Ask a person to run `dseg daemon --stop --force`, or stop it without `force` once nothing uses it."));
    }
    if p.background_only && !process.background {
        return Err(ApiError::new(
            ErrorKind::PolicyDenied,
            "it was started by hand, possibly with options of its own",
        ));
    }
    // No session opens between the checks and the decision to stop.
    let _opening = shared.opening.lock().await;
    let sessions: Vec<_> = shared.sessions().iter().map(|s| s.handle).collect();
    let others = shared.connected_besides(ctx.client.id);
    if !p.force {
        let open = |n: usize, one: &str, many: &str| match n {
            0 => None,
            1 => Some(format!("one {one}")),
            n => Some(format!("{n} {many}")),
        };
        let uses: Vec<String> = [
            open(sessions.len(), "open session", "open sessions"),
            open(others, "other connected client", "other connected clients"),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !uses.is_empty() {
            return Err(ApiError::new(
                ErrorKind::Busy,
                format!("the debug server is in use: {}", uses.join(" and ")),
            )
            .hint("Close the sessions with session.close and the programs connected to it (the app, an agent's `dseg mcp`), or have a person run `dseg daemon --stop --force`."));
        }
    }
    shared.stopping.send_replace(true);
    let summary = match sessions.len() {
        0 => format!("{} is stopping.", shared.config.name),
        n => format!(
            "{} is stopping, which closes {n} session{}; the targets run on.",
            shared.config.name,
            if n == 1 { "" } else { "s" }
        ),
    };
    Ok(Reply::new(summary, ServerStopping { sessions }))
}
