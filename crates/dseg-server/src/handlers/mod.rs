//! The method handlers, the router that dispatches to them, and the policy around every
//! call: leases before, the journal after.

mod breakpoint;
mod core;
mod flash;
mod mem;
mod meta;
mod rtt;
mod session;
mod sym;
mod watchpoint;

use std::sync::Arc;

use dseg_api::api::{BoxFuture, CallInfo, Hooks, Router};
use dseg_api::error::{ApiError, ApiResult};
use dseg_api::handle::SessionHandle;
use dseg_api::methods::events::EventKind;
use dseg_api::methods::{
    api as m_api, breakpoint as m_bp, chip, confirm, core as m_core, events, fault,
    flash as m_flash, job, lease, mem as m_mem, probe, record, resource, rtt as m_rtt,
    server as m_server, session as m_session, sym as m_sym, var, watchpoint as m_wp,
};
use dseg_api::tier::Tier;
use dseg_sym::ResolvedLocation;
use serde_json::{Value, json};

use crate::session::Ses;
use crate::shared::Shared;

/// Every method the server answers.
pub(crate) fn router(shared: Shared) -> Router<Shared> {
    Router::new(shared)
        .hooks(Policy)
        .route::<m_api::ApiDescribe, _, _>(meta::describe)
        .route::<m_api::ClientHello, _, _>(meta::hello)
        .route::<probe::ProbeList, _, _>(session::probes)
        .route::<m_session::SessionOpen, _, _>(session::open)
        .route::<m_session::SessionClose, _, _>(session::close)
        .route::<m_session::SessionList, _, _>(session::list)
        .route::<m_session::SessionStatus, _, _>(session::status)
        .route::<m_session::SessionLoadImage, _, _>(session::load_image)
        .route::<chip::ChipInfo, _, _>(session::chip)
        .route::<chip::ChipSearch, _, _>(session::search)
        .route::<m_core::CoreHalt, _, _>(core::halt)
        .route::<m_core::CoreResume, _, _>(core::resume)
        .route::<m_core::CoreStep, _, _>(core::step)
        .route::<m_core::CoreReset, _, _>(core::reset)
        .route::<m_core::CoreRegisters, _, _>(core::registers)
        .route::<m_core::CoreWriteRegister, _, _>(core::write_register)
        .route::<m_core::CoreBacktrace, _, _>(core::backtrace)
        .route::<m_core::CoreRunUntil, _, _>(crate::run_until::run_until)
        .route::<fault::FaultDiagnose, _, _>(core::diagnose)
        .route::<m_bp::BreakpointSet, _, _>(breakpoint::set)
        .route::<m_bp::BreakpointClear, _, _>(breakpoint::clear)
        .route::<m_bp::BreakpointList, _, _>(breakpoint::list)
        .route::<m_wp::WatchpointSet, _, _>(watchpoint::set)
        .route::<m_wp::WatchpointClear, _, _>(watchpoint::clear)
        .route::<m_wp::WatchpointList, _, _>(watchpoint::list)
        .route::<m_mem::MemRead, _, _>(mem::read)
        .route::<m_mem::MemWrite, _, _>(mem::write)
        .route::<var::VarInspect, _, _>(sym::inspect)
        .route::<var::VarSet, _, _>(sym::set)
        .route::<m_sym::SymLookup, _, _>(sym::lookup)
        .route::<m_sym::SymSource, _, _>(sym::source)
        .route::<m_flash::FlashProgram, _, _>(flash::program)
        .route::<m_flash::FlashErase, _, _>(flash::erase)
        .route::<m_rtt::RttRead, _, _>(rtt::read)
        .route::<m_rtt::RttQuery, _, _>(rtt::query)
        .route::<m_rtt::RttSend, _, _>(rtt::send)
        .route::<m_rtt::RttSummary, _, _>(rtt::summary)
        .route::<events::EventsWait, _, _>(meta::wait)
        .route::<job::JobStatus, _, _>(meta::job_status)
        .route::<job::JobWait, _, _>(meta::job_wait)
        .route::<job::JobCancel, _, _>(meta::job_cancel)
        .route::<record::RecordQuery, _, _>(meta::record)
        .route::<lease::LeaseStatus, _, _>(meta::lease_status)
        .route::<lease::LeaseRelease, _, _>(meta::lease_release)
        .route::<lease::LeaseTake, _, _>(meta::lease_take)
        .route::<confirm::ConfirmGrant, _, _>(meta::confirm_grant)
        .route::<confirm::ConfirmList, _, _>(meta::confirm_list)
        .route::<resource::ResourceRead, _, _>(meta::resource_read)
        .route::<m_server::ServerStop, _, _>(meta::stop)
}

/// Control-tier methods that do not need the session's lease: they open a session, are
/// about the lease itself or the server, or are a person's decision.
const LEASE_EXEMPT: &[&str] = &[
    "session.open",
    "lease.take",
    "lease.release",
    "job.cancel",
    "confirm.grant",
    "server.stop",
];

/// Successful calls not worth a journal entry: reads that clients repeat.
const QUIET: &[&str] = &[
    "api.describe",
    "client.hello",
    "probe.list",
    "session.list",
    "session.status",
    "events.wait",
    "job.status",
    "job.wait",
    "record.query",
    "lease.status",
    "confirm.list",
    "resource.read",
    "rtt.read",
    "rtt.query",
    "rtt.summary",
    "sym.lookup",
    "sym.source",
    "chip.info",
    "chip.search",
    "breakpoint.list",
    "watchpoint.list",
    "mem.read",
    "var.inspect",
    "core.registers",
    "core.backtrace",
];

/// Leases before control calls; the journal after every call that changes something.
struct Policy;

impl Hooks<Shared> for Policy {
    fn before<'a>(
        &'a self,
        shared: &'a Shared,
        call: &'a CallInfo<'a>,
    ) -> BoxFuture<'a, ApiResult<()>> {
        Box::pin(async move {
            if call.tier < Tier::Control || LEASE_EXEMPT.contains(&call.method) {
                return Ok(());
            }
            // A control call read just before its client disconnected must not take control
            // after the disconnect released it: nobody would be left to give it back.
            if shared.is_gone(call.ctx.client.id) {
                return Err(ApiError::new(
                    dseg_api::ErrorKind::NotFound,
                    format!("{} has disconnected", call.ctx.client.label()),
                ));
            }
            // An unknown or ambiguous session is the handler's to report.
            let Some(ses) = shared.session_of_params(call.params) else {
                return Ok(());
            };
            let change = ses.claim(&call.ctx.client, shared.config.lease_idle, true)?;
            let _ = call.session.set(ses.handle);
            if let Some(change) = change {
                shared.events.push(
                    Some(ses.handle),
                    EventKind::Lease,
                    change.clone(),
                    json!({"holder": call.ctx.client.label()}),
                );
                shared.journal.record(
                    call.ctx.client.label(),
                    "lease.take",
                    Some(Tier::Control),
                    Some(ses.handle),
                    &Value::Null,
                    "ok",
                    change,
                );
            }
            Ok(())
        })
    }

    fn after<'a>(
        &'a self,
        shared: &'a Shared,
        call: &'a CallInfo<'a>,
        outcome: &'a ApiResult<Value>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            // The control call `before` counted on the lease has finished.
            if let Some(ses) = call.session.get().and_then(|h| shared.find_session(*h)) {
                ses.end_call(call.ctx.client.id);
            }
            let session = match outcome {
                Ok(v) => v
                    .pointer("/state/session")
                    .and_then(|s| serde_json::from_value::<SessionHandle>(s.clone()).ok()),
                Err(_) => None,
            }
            .or_else(|| {
                call.params
                    .get("session")
                    .and_then(|s| serde_json::from_value::<SessionHandle>(s.clone()).ok())
            });
            // A long poll can finish after its client disconnected; listing the client then
            // would keep it on the session for good.
            if outcome.is_ok()
                && !shared.is_gone(call.ctx.client.id)
                && let Some(ses) = session.and_then(|h| shared.find_session(h))
            {
                ses.touch_client(&call.ctx.client);
            }
            if outcome.is_ok() && QUIET.contains(&call.method) {
                return;
            }
            let (result, summary) = match outcome {
                Ok(v) => (
                    "ok",
                    v.get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                ),
                Err(e) => (e.kind.as_str(), e.message.clone()),
            };
            shared.journal.record(
                call.ctx.client.label(),
                call.method,
                Some(call.tier),
                session,
                call.params,
                result,
                summary,
            );
        })
    }
}

/// Resolves a code location ("main.c:48", "pid_update", "0x08000412") in a session's image.
/// Addresses work without an image.
pub(crate) fn resolve_location(ses: &Ses, spec: &str) -> ApiResult<ResolvedLocation> {
    let trimmed = spec.trim();
    let address = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(&hex.replace('_', ""), 16).ok()
    } else {
        None
    };
    match (ses.image(), address) {
        (Some(image), _) => image
            .symbols
            .resolve_location(trimmed)
            .map_err(crate::convert::sym_error),
        (None, Some(a)) => Ok(ResolvedLocation {
            addresses: vec![a & !1],
            function: None,
            file: None,
            line: None,
            note: None,
        }),
        (None, None) => Err(ses
            .require_image("finding code by function or file:line")
            .unwrap_err()),
    }
}

/// A session's handle as JSON, for `next` suggestions.
pub(crate) fn sid(ses: &Arc<Ses>) -> Value {
    json!(ses.handle)
}

/// The error for a call that names neither of two alternatives, or both.
pub(crate) fn one_of(what: &str, a: &str, b: &str) -> ApiError {
    ApiError::invalid_params(format!("{what} needs exactly one of `{a}` or `{b}`"))
}
