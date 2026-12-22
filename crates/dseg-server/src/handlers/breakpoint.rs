//! breakpoint.*.

use dseg_api::api::Ctx;
use dseg_api::error::{ApiError, ApiResult};
use dseg_api::methods::breakpoint::{
    BreakpointClear, BreakpointInfo, BreakpointList, BreakpointSet, Breakpoints, Cleared,
};
use dseg_api::reply::{Next, Reply};
use dseg_engine as engine;
use serde_json::json;

use super::{resolve_location, sid};
use crate::condition::Condition;
use crate::convert::engine_error;
use crate::session::{Bp, Ses};
use crate::shared::Shared;

/// Hardware breakpoint comparators of core 0, and how many are free.
async fn slots(ses: &Ses) -> (u8, u8) {
    let total = ses
        .engine
        .target()
        .cores
        .first()
        .map_or(0, |c| c.breakpoints);
    let used = ses
        .engine
        .breakpoints(engine::CoreId(0))
        .await
        .map_or(0, |b| {
            b.iter().filter(|b| b.comparator.is_some()).count() as u8
        });
    (total, total.saturating_sub(used))
}

pub(crate) async fn set(
    shared: Shared,
    _ctx: Ctx,
    p: BreakpointSet,
) -> ApiResult<Reply<BreakpointInfo>> {
    let ses = shared.session(p.session)?;
    if let Some(c) = &p.condition {
        let parsed = Condition::parse(c)?;
        if ses.image().is_none() {
            return Err(ses.require_image("a breakpoint condition").unwrap_err());
        }
        let _ = parsed;
    }
    let resolved = resolve_location(&ses, &p.location)?;
    let Some(&address) = resolved.addresses.first() else {
        return Err(ApiError::not_found(format!("{} has no code", p.location)));
    };
    let core = engine::CoreId(0);
    let changing = ses.breakpoint_changes.lock().await;
    let existing = {
        let mut bps = ses.breakpoints.lock().unwrap_or_else(|p| p.into_inner());
        match bps.iter_mut().find(|b| b.address == address) {
            Some(b) => {
                // A temporary breakpoint of a step or run becomes the client's.
                b.temporary = false;
                b.condition = p.condition.clone();
                b.hit_count = p.hit_count;
                b.requested = p.location.clone();
                Some(b.info())
            }
            None => None,
        }
    };
    let info = match existing {
        Some(info) => info,
        None => {
            ses.engine
                .set_breakpoint(core, address)
                .await
                .map_err(|e| {
                    let full = matches!(e, engine::Error::NoFreeComparator { .. });
                    let e = engine_error(e);
                    if full {
                        e.hint("Every hardware breakpoint is in use. Clear one with breakpoint.clear, or use core.run_until with a breakpoint condition, which borrows one only while it runs.")
                    } else {
                        e
                    }
                })?;
            let bp = Bp {
                handle: shared.next_breakpoint(),
                address,
                location: ses.location(address),
                requested: p.location.clone(),
                condition: p.condition.clone(),
                hit_count: p.hit_count,
                hits: 0,
                temporary: false,
            };
            let info = bp.info();
            ses.breakpoints
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(bp);
            info
        }
    };
    drop(changing);
    let (total, free) = slots(&ses).await;
    let mut summary = format!("{} at {}", info.breakpoint, info.location);
    if let Some(c) = &info.condition {
        summary.push_str(&format!(", when {c}"));
    }
    if let Some(n) = info.hit_count {
        summary.push_str(&format!(", from hit {n}"));
    }
    summary.push_str(&format!("; {free} of {total} hardware breakpoints free."));
    if let Some(note) = &resolved.note {
        summary.push_str(&format!(" Note: {note}."));
    }
    if resolved.addresses.len() > 1 {
        summary.push_str(&format!(
            " The location has {} copies (inlined or duplicated); this breakpoint covers the first.",
            resolved.addresses.len()
        ));
    }
    let handle = info.breakpoint;
    Ok(Reply::new(summary, info)
        .with_state(ses.state())
        .next(Next::new(
            "core.run_until",
            json!({"session": sid(&ses), "until": [{"breakpoint": handle.to_string()}], "timeout_ms": 10000}),
            "Run until it is hit.",
        )))
}

pub(crate) async fn clear(
    shared: Shared,
    _ctx: Ctx,
    p: BreakpointClear,
) -> ApiResult<Reply<Cleared>> {
    let ses = shared.session(p.session)?;
    let given = usize::from(p.breakpoint.is_some())
        + usize::from(p.location.is_some())
        + usize::from(p.all);
    if given != 1 {
        return Err(ApiError::invalid_params(
            "breakpoint.clear needs exactly one of `breakpoint`, `location` or `all`",
        ));
    }
    let addresses: Vec<u64> = match &p.location {
        Some(spec) => resolve_location(&ses, spec)?.addresses,
        None => Vec::new(),
    };
    let changing = ses.breakpoint_changes.lock().await;
    let removed: Vec<Bp> = {
        let mut bps = ses.breakpoints.lock().unwrap_or_else(|p| p.into_inner());
        let (gone, kept): (Vec<Bp>, Vec<Bp>) = bps.drain(..).partition(|b| {
            !b.temporary
                && (p.all || p.breakpoint == Some(b.handle) || addresses.contains(&b.address))
        });
        *bps = kept;
        gone
    };
    if removed.is_empty() && !p.all {
        return Err(ApiError::not_found(match (&p.breakpoint, &p.location) {
            (Some(h), _) => format!("there is no breakpoint {h}"),
            (_, Some(l)) => format!("there is no breakpoint at {l}"),
            _ => "no breakpoint matches".into(),
        })
        .next(Next::new(
            "breakpoint.list",
            json!({"session": sid(&ses)}),
            "See the breakpoints.",
        )));
    }
    for b in &removed {
        let _ = ses
            .engine
            .clear_breakpoint(engine::CoreId(0), b.address)
            .await;
    }
    drop(changing);
    let cleared: Vec<_> = removed.iter().map(|b| b.handle).collect();
    let (total, free) = slots(&ses).await;
    let summary = match cleared.len() {
        0 => format!("There were no breakpoints; {free} of {total} free."),
        _ => format!(
            "Cleared {}; {free} of {total} hardware breakpoints free.",
            cleared
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    Ok(Reply::new(summary, Cleared { cleared }).with_state(ses.state()))
}

pub(crate) async fn list(
    shared: Shared,
    _ctx: Ctx,
    p: BreakpointList,
) -> ApiResult<Reply<Breakpoints>> {
    let ses = shared.session(p.session)?;
    let breakpoints = ses.breakpoint_infos();
    let (total, free) = slots(&ses).await;
    let summary = match breakpoints.len() {
        0 => format!("No breakpoints; {free} of {total} hardware breakpoints free."),
        _ => format!(
            "{}; {free} of {total} free.",
            breakpoints
                .iter()
                .map(|b| format!("{} at {} ({} hits)", b.breakpoint, b.location, b.hits))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    Ok(Reply::new(
        summary,
        Breakpoints {
            breakpoints,
            hardware_slots: total,
            free_slots: free,
        },
    )
    .with_state(ses.state()))
}
