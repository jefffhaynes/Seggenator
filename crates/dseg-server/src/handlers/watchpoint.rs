//! watchpoint.*.

use dseg_api::api::Ctx;
use dseg_api::error::{ApiError, ApiResult};
use dseg_api::methods::watchpoint::{
    WatchAccess, WatchpointClear, WatchpointInfo, WatchpointList, WatchpointSet, Watchpoints,
    WatchpointsCleared,
};
use dseg_api::reply::{Next, Reply};
use dseg_api::values::Addr;
use dseg_engine as engine;
use serde_json::json;

use super::sid;
use crate::convert::engine_error;
use crate::session::Ses;
use crate::shared::Shared;

/// Watchpoints are set on the main core, as breakpoints are.
const CORE: engine::CoreId = engine::CoreId(0);

fn access(kind: engine::WatchKind) -> WatchAccess {
    match kind {
        engine::WatchKind::Read => WatchAccess::Read,
        engine::WatchKind::Write => WatchAccess::Write,
        engine::WatchKind::ReadWrite => WatchAccess::ReadWrite,
    }
}

fn kind(access: WatchAccess) -> engine::WatchKind {
    match access {
        WatchAccess::Read => engine::WatchKind::Read,
        WatchAccess::Write => engine::WatchKind::Write,
        WatchAccess::ReadWrite => engine::WatchKind::ReadWrite,
    }
}

fn info(ses: &Ses, w: &engine::Watchpoint) -> WatchpointInfo {
    WatchpointInfo {
        address: Addr(w.address),
        length: w.len,
        access: access(w.kind),
        symbol: ses.points_to(w.address),
    }
}

/// "writes to", "reads of" or "reads and writes of".
fn verb(access: WatchAccess) -> &'static str {
    match access {
        WatchAccess::Write => "writes to",
        WatchAccess::Read => "reads of",
        WatchAccess::ReadWrite => "reads and writes of",
    }
}

/// Data watchpoint comparators of the main core, and how many are free.
async fn slots(ses: &Ses) -> ApiResult<(Vec<engine::Watchpoint>, u8, u8)> {
    let total = ses
        .engine
        .target()
        .cores
        .first()
        .map_or(0, |c| c.watchpoints);
    let set = ses.engine.watchpoints(CORE).await.map_err(engine_error)?;
    let free = total.saturating_sub(set.len() as u8);
    Ok((set, total, free))
}

pub(crate) async fn set(
    shared: Shared,
    _ctx: Ctx,
    p: WatchpointSet,
) -> ApiResult<Reply<WatchpointInfo>> {
    let ses = shared.session(p.session)?;
    let (address, size) = match (&p.address, &p.symbol) {
        (Some(a), None) => (a.0, None),
        (None, Some(s)) => super::mem::symbol(&ses, s)?,
        _ => return Err(super::one_of("watchpoint.set", "address", "symbol")),
    };
    let length = match p.length {
        Some(n) => n,
        None => match size {
            Some(s) => u32::try_from(s).map_err(|_| {
                ApiError::invalid_params(format!(
                    "{} is {s} bytes, more than a watchpoint covers; give a `length` for the part to watch",
                    p.symbol.as_deref().unwrap_or("the variable")
                ))
            })?,
            None => 4,
        },
    };
    if length == 0 {
        return Err(ApiError::invalid_params("length must be at least 1"));
    }
    let wanted = kind(p.access);
    // Setting the same watchpoint again changes nothing; one at the same address that
    // differs is replaced, so that one address never holds two comparators.
    let existing = ses
        .engine
        .watchpoints(CORE)
        .await
        .map_err(engine_error)?
        .into_iter()
        .find(|w| w.address == address);
    let watchpoint = match existing {
        Some(w) if w.len == length && w.kind == wanted => w,
        other => {
            if other.is_some() {
                ses.engine
                    .clear_watchpoint(CORE, address)
                    .await
                    .map_err(engine_error)?;
            }
            ses.engine
                .set_watchpoint(CORE, address, length, wanted)
                .await
                .map_err(|e| {
                    let full = matches!(e, engine::Error::NoFreeComparator { .. });
                    let mut error = engine_error(e);
                    if full {
                        error.next.clear();
                        error = error
                            .hint("Every data watchpoint comparator is in use; clear one with watchpoint.clear.")
                            .next(Next::new(
                                "watchpoint.list",
                                json!({"session": sid(&ses)}),
                                "See the watchpoints that hold the comparators.",
                            ));
                    }
                    error
                })?
        }
    };
    let info = info(&ses, &watchpoint);
    let (_, total, free) = slots(&ses).await?;
    let what = info
        .symbol
        .as_ref()
        .map_or(String::new(), |s| format!(" ({s})"));
    let summary = format!(
        "Watching {} {} byte(s) at {}{what}; {free} of {total} watchpoints free.",
        verb(info.access),
        info.length,
        info.address
    );
    Ok(Reply::new(summary, info)
        .with_state(ses.state())
        .next(Next::new(
            "core.run_until",
            json!({"session": sid(&ses), "timeout_ms": 10000}),
            "Run until the watchpoint (or anything else) halts the core.",
        )))
}

pub(crate) async fn clear(
    shared: Shared,
    _ctx: Ctx,
    p: WatchpointClear,
) -> ApiResult<Reply<WatchpointsCleared>> {
    let ses = shared.session(p.session)?;
    let addresses: Vec<u64> = match (&p.address, p.all) {
        (Some(a), false) => vec![a.0],
        (None, true) => ses
            .engine
            .watchpoints(CORE)
            .await
            .map_err(engine_error)?
            .iter()
            .map(|w| w.address)
            .collect(),
        _ => {
            return Err(ApiError::invalid_params(
                "watchpoint.clear needs exactly one of `address` or `all`",
            ));
        }
    };
    let mut cleared = Vec::new();
    for address in addresses {
        if ses
            .engine
            .clear_watchpoint(CORE, address)
            .await
            .map_err(engine_error)?
        {
            cleared.push(Addr(address));
        }
    }
    if let (Some(a), true) = (&p.address, cleared.is_empty()) {
        return Err(
            ApiError::not_found(format!("there is no watchpoint at {a}")).next(Next::new(
                "watchpoint.list",
                json!({"session": sid(&ses)}),
                "See the watchpoints.",
            )),
        );
    }
    let summary = match cleared.len() {
        0 => "There were no watchpoints to clear.".to_owned(),
        1 => format!("Cleared the watchpoint at {}.", cleared[0]),
        n => format!("Cleared {n} watchpoints."),
    };
    Ok(Reply::new(summary, WatchpointsCleared { cleared }).with_state(ses.state()))
}

pub(crate) async fn list(
    shared: Shared,
    _ctx: Ctx,
    p: WatchpointList,
) -> ApiResult<Reply<Watchpoints>> {
    let ses = shared.session(p.session)?;
    let (set, total, free) = slots(&ses).await?;
    let watchpoints: Vec<WatchpointInfo> = set.iter().map(|w| info(&ses, w)).collect();
    let mut summary = match watchpoints.len() {
        0 => "No watchpoints".to_owned(),
        1 => "1 watchpoint".to_owned(),
        n => format!("{n} watchpoints"),
    };
    summary.push_str(&format!("; {free} of {total} comparators free."));
    Ok(Reply::new(
        summary,
        Watchpoints {
            watchpoints,
            hardware_slots: total,
            free_slots: free,
        },
    )
    .with_state(ses.state()))
}
