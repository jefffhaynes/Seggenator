//! Follows the engine's events: turns them into the server's events and journal entries,
//! and applies breakpoint conditions and hit counts, resuming the core when a breakpoint
//! hit does not count.

use std::sync::Arc;

use dseg_api::methods::events::EventKind;
use dseg_engine as engine;
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;

use crate::condition::Condition;
use crate::convert::{fault_name, halt_reason};
use crate::session::Ses;
use crate::shared::Shared;

pub(crate) fn start(shared: &Shared) {
    let mut rx = shared.engine.subscribe();
    let weak = Arc::downgrade(&shared.0);
    tokio::spawn(async move {
        loop {
            let event = match rx.recv().await {
                Ok(event) => event,
                Err(RecvError::Lagged(n)) => {
                    tracing::warn!("the server missed {n} engine events");
                    continue;
                }
                Err(RecvError::Closed) => break,
            };
            let Some(inner) = weak.upgrade() else { break };
            handle(&Shared(inner), event).await;
        }
    });
}

/// Whether a breakpoint hit counts, after its hit count and condition. Counts the hit.
pub(crate) async fn breakpoint_counts(ses: &Arc<Ses>, core: engine::CoreId, address: u64) -> bool {
    let (condition, enough) = {
        let mut bps = ses.breakpoints.lock().unwrap_or_else(|p| p.into_inner());
        let Some(bp) = bps.iter_mut().find(|b| b.address == address) else {
            return true;
        };
        bp.hits += 1;
        (
            bp.condition.clone(),
            bp.hit_count.is_none_or(|n| bp.hits >= n),
        )
    };
    if !enough {
        return false;
    }
    let Some(text) = condition else {
        return true;
    };
    let Ok(condition) = Condition::parse(&text) else {
        return true;
    };
    let limits = dseg_sym::Limits {
        max_depth: 1,
        max_elements: 1,
        max_string: 40,
    };
    match crate::symbolic::inspect(ses, core, condition.expression.clone(), 0, limits).await {
        Ok(v) => condition.holds(&v.value),
        // A condition that cannot be evaluated stops, so that the person sees why.
        Err(_) => true,
    }
}

async fn handle(shared: &Shared, event: engine::Event) {
    let Some(id) = event.session else { return };
    let handle = dseg_api::SessionHandle(id.0);
    let ses = shared.find_session(handle);
    let location = |pc: Option<u64>| match (&ses, pc) {
        (Some(s), Some(pc)) => Some(s.location(pc)),
        (None, Some(pc)) => Some(dseg_api::Location::address(pc)),
        _ => None,
    };
    let journal = |method: &str, summary: &str| {
        shared.journal.record(
            "target".into(),
            method,
            None,
            Some(handle),
            &serde_json::Value::Null,
            "ok",
            summary.to_owned(),
        );
    };
    match event.kind {
        engine::EventKind::SessionOpened { probe } => {
            shared.events.push_at(
                event.at_us,
                Some(handle),
                EventKind::Session,
                format!("{handle} opened on probe:{probe}"),
                json!({"opened": true, "probe": format!("probe:{probe}")}),
            );
        }
        engine::EventKind::SessionClosed => {
            shared.events.push_at(
                event.at_us,
                Some(handle),
                EventKind::Session,
                format!("{handle} closed"),
                json!({"opened": false}),
            );
        }
        engine::EventKind::Halted { core, reason, pc } => {
            if let (engine::HaltReason::Breakpoint { address }, Some(ses)) = (&reason, &ses)
                && !breakpoint_counts(ses, core, *address).await
            {
                if let Err(e) = ses.engine.resume(core).await {
                    tracing::warn!("could not resume after a breakpoint that did not count: {e}");
                }
                return;
            }
            if matches!(reason, engine::HaltReason::Step) {
                return;
            }
            let at = location(pc);
            let noted = ses.as_ref().and_then(|s| s.halted_for(core, &reason));
            let reason_api = noted.unwrap_or_else(|| {
                halt_reason(&reason, |a| ses.as_ref().and_then(|s| s.breakpoint_at(a)))
            });
            let place = at.as_ref().map_or(String::new(), |l| {
                format!(" {}", crate::symbolic::whereabouts(l))
            });
            let (kind, summary) = match &reason {
                engine::HaltReason::Fault { fault } => (
                    EventKind::Fault,
                    format!("core {} faulted: {}{place}", core.0, fault_name(*fault)),
                ),
                engine::HaltReason::Lockup => (
                    EventKind::Fault,
                    format!("core {} locked up{place}", core.0),
                ),
                _ => (
                    EventKind::Halt,
                    format!("core {} halted{place}: {reason_api}", core.0),
                ),
            };
            shared.events.push_at(
                event.at_us,
                Some(handle),
                kind,
                summary.clone(),
                json!({"core": core.0, "reason": reason_api, "pc": at}),
            );
            if kind == EventKind::Fault
                || matches!(
                    reason,
                    engine::HaltReason::Breakpoint { .. } | engine::HaltReason::Watchpoint { .. }
                )
            {
                journal(
                    if kind == EventKind::Fault {
                        "target.fault"
                    } else {
                        "target.halt"
                    },
                    &summary,
                );
            }
        }
        engine::EventKind::Resumed { core } => {
            if let Some(ses) = &ses {
                ses.resumed(Some(core));
            }
            shared.events.push_at(
                event.at_us,
                Some(handle),
                EventKind::Resume,
                format!("core {} resumed", core.0),
                json!({"core": core.0}),
            );
        }
        engine::EventKind::Reset { kind } => {
            if let Some(ses) = &ses {
                ses.resumed(None);
            }
            let summary = match kind {
                Some(engine::ResetKind::Run) => "the target was reset and runs".to_owned(),
                Some(engine::ResetKind::Halt) => {
                    "the target was reset and halted at its reset vector".to_owned()
                }
                Some(engine::ResetKind::Hold) => "the target is held in reset".to_owned(),
                None => "the target reset itself".to_owned(),
            };
            shared.events.push_at(
                event.at_us,
                Some(handle),
                EventKind::Reset,
                summary.clone(),
                json!({"by_client": kind.is_some()}),
            );
            if kind.is_none() {
                journal("target.reset", &summary);
            }
        }
        engine::EventKind::ContactLost { message } => {
            let summary = "the target stopped answering: it lost power, its cable came loose, \
                           or it sleeps too deeply to be debugged"
                .to_owned();
            shared.events.push_at(
                event.at_us,
                Some(handle),
                EventKind::Power,
                summary.clone(),
                json!({"answers": false, "message": message}),
            );
            journal("target.lost", &summary);
        }
        engine::EventKind::ContactRestored => {
            let summary = "the target answers again".to_owned();
            shared.events.push_at(
                event.at_us,
                Some(handle),
                EventKind::Power,
                summary.clone(),
                json!({"answers": true}),
            );
            journal("target.found", &summary);
        }
        engine::EventKind::TargetVoltage { millivolts } => {
            let summary = format!(
                "target voltage is now {:.2} V",
                f32::from(millivolts) / 1000.0
            );
            shared.events.push_at(
                event.at_us,
                Some(handle),
                EventKind::Power,
                summary.clone(),
                json!({"vtref_v": f32::from(millivolts) / 1000.0}),
            );
            journal("target.power", &summary);
        }
        engine::EventKind::ProbeLost { message } => {
            let summary = format!("the probe of {handle} stopped answering: {message}");
            shared.events.push_at(
                event.at_us,
                Some(handle),
                EventKind::ProbeDetached,
                summary.clone(),
                json!({"message": message}),
            );
            journal("probe.lost", &summary);
        }
    }
}
