//! core.run_until: resume, then wait for the first of several stop conditions.

use std::sync::Arc;
use std::time::Duration;

use dseg_api::HaltReason;
use dseg_api::api::Ctx;
use dseg_api::error::{ApiError, ApiResult};
use dseg_api::handle::BreakpointHandle;
use dseg_api::methods::core::{
    CoreRunUntil, OnTimeout, RunOutcome, StopCondition, StopKind, Variable, VariableTest,
};
use dseg_api::methods::events::{Event, EventKind};
use dseg_api::methods::rtt::RttLine;
use dseg_api::reply::{Next, Reply};
use dseg_engine as engine;
use dseg_rtt::{Limits, Query};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::condition::{Op, compare, number};
use crate::convert::engine_error;
use crate::events::now_us;
use crate::session::Ses;
use crate::shared::Shared;
use crate::stepping::TempBreakpoints;
use crate::symbolic::{brief, whereabouts};

/// Longest run_until may wait.
const MAX_TIMEOUT_MS: u32 = 600_000;

/// How often variable and RTT conditions are checked.
const CHECK_EVERY: Duration = Duration::from_millis(10);

/// A stop condition, ready to check.
enum Watch {
    Breakpoint {
        addresses: Vec<u64>,
    },
    Rtt {
        query: Query,
        halt: bool,
    },
    Fault,
    Variable {
        expression: String,
        test: VariableTest,
        start: Value,
        halt: bool,
    },
    Reset,
}

/// What a check found.
struct Stop {
    kind: StopKind,
    condition: Option<u32>,
    rtt_match: Option<RttLine>,
    variable: Option<Variable>,
    event: Option<Event>,
}

impl Stop {
    fn new(kind: StopKind, condition: Option<u32>) -> Stop {
        Stop {
            kind,
            condition,
            rtt_match: None,
            variable: None,
            event: None,
        }
    }
}

fn passes(test: &VariableTest, start: &Value, now: &Value) -> bool {
    match test {
        VariableTest::Changes(_) => now != start,
        VariableTest::Equals(v) => compare(now, Op::Eq, v),
        VariableTest::NotEquals(v) => compare(now, Op::Ne, v),
        VariableTest::Above(x) => number(now).is_some_and(|n| n > *x),
        VariableTest::Below(x) => number(now).is_some_and(|n| n < *x),
    }
}

const VARIABLE_LIMITS: dseg_sym::Limits = dseg_sym::Limits {
    max_depth: 2,
    max_elements: 8,
    max_string: 60,
};

/// Turns the request's conditions into watches, setting breakpoints for locations.
async fn prepare(
    shared: &Shared,
    ses: &Arc<Ses>,
    core: engine::CoreId,
    until: &[StopCondition],
    temps: &mut TempBreakpoints,
) -> ApiResult<Vec<Watch>> {
    let mut watches = Vec::new();
    for (i, c) in until.iter().enumerate() {
        let watch = match c {
            StopCondition::Breakpoint(spec) => {
                let addresses = if let Some(handle) = spec
                    .starts_with(BreakpointHandle::PREFIX)
                    .then(|| spec.parse::<BreakpointHandle>().ok())
                    .flatten()
                {
                    let bps = ses.breakpoints.lock().unwrap_or_else(|p| p.into_inner());
                    let Some(bp) = bps.iter().find(|b| b.handle == handle) else {
                        return Err(ApiError::not_found(format!(
                            "until[{i}]: there is no breakpoint {handle}"
                        ))
                        .next(Next::new(
                            "breakpoint.list",
                            json!({"session": ses.handle}),
                            "See the breakpoints.",
                        )));
                    };
                    vec![bp.address]
                } else {
                    let resolved =
                        crate::handlers::resolve_location(ses, spec).map_err(|e| ApiError {
                            message: format!("until[{i}]: {}", e.message),
                            ..e
                        })?;
                    resolved.addresses
                };
                for address in &addresses {
                    temps.add(*address, shared).await?;
                }
                Watch::Breakpoint { addresses }
            }
            StopCondition::Rtt(r) => {
                let query = crate::rtt::condition_query(r)?;
                if !query.is_streamable() {
                    return Err(ApiError::invalid_params(format!(
                        "until[{i}]: the RTT query uses time-window terms (since, until, last, before, after, around, tail), which a stop condition cannot use"
                    )));
                }
                if ses.with_rtt(|_| ()).is_none() {
                    return Err(ApiError::unsupported(format!(
                        "until[{i}]: RTT capture is not running on {}",
                        ses.handle
                    ))
                    .hint("Load the firmware image with session.load_image; RTT starts with it."));
                }
                Watch::Rtt {
                    query,
                    halt: r.halt,
                }
            }
            StopCondition::Fault(_) => Watch::Fault,
            StopCondition::Reset(_) => Watch::Reset,
            StopCondition::Variable(v) => {
                let start =
                    crate::symbolic::inspect(ses, core, v.expression.clone(), 0, VARIABLE_LIMITS)
                        .await
                        .map_err(|e| ApiError {
                            message: format!("until[{i}]: {}", e.message),
                            ..e
                        })?;
                Watch::Variable {
                    expression: v.expression.clone(),
                    test: v.test.clone(),
                    start: start.value,
                    halt: v.halt,
                }
            }
        };
        watches.push(watch);
    }
    Ok(watches)
}

/// Checks the conditions that are read while the core runs: RTT lines and variables.
async fn check_running(
    ses: &Arc<Ses>,
    core: engine::CoreId,
    watches: &[Watch],
    rtt_cursor: &mut u64,
) -> ApiResult<Option<(Stop, bool)>> {
    let next_cursor = ses.rtt_log.next_seq();
    for (i, w) in watches.iter().enumerate() {
        match w {
            Watch::Rtt { query, halt } => {
                let page = ses.rtt_log.read(
                    *rtt_cursor,
                    Some(query),
                    Limits {
                        max_records: 1,
                        max_bytes: 4096,
                    },
                );
                if let Some(r) = page.records.first() {
                    let mut stop = Stop::new(StopKind::Rtt, Some(i as u32));
                    stop.rtt_match = Some(crate::rtt::line(r));
                    return Ok(Some((stop, *halt)));
                }
            }
            Watch::Variable {
                expression,
                test,
                start,
                halt,
            } => {
                let now =
                    crate::symbolic::inspect(ses, core, expression.clone(), 0, VARIABLE_LIMITS)
                        .await?;
                if passes(test, start, &now.value) {
                    let mut stop = Stop::new(StopKind::Variable, Some(i as u32));
                    stop.variable = Some(Variable {
                        name: expression.clone(),
                        type_name: now.type_name,
                        value: now.value,
                        location: now.location,
                    });
                    return Ok(Some((stop, *halt)));
                }
            }
            _ => {}
        }
    }
    *rtt_cursor = next_cursor;
    Ok(None)
}

/// Which condition a stop event meets.
fn classify(ses: &Ses, core: engine::CoreId, watches: &[Watch], event: Event) -> Option<Stop> {
    match event.kind {
        EventKind::Fault => {
            let index = watches.iter().position(|w| matches!(w, Watch::Fault));
            let mut stop = Stop::new(StopKind::Fault, index.map(|i| i as u32));
            stop.event = Some(event);
            Some(stop)
        }
        EventKind::Reset => {
            let index = watches.iter().position(|w| matches!(w, Watch::Reset))?;
            let mut stop = Stop::new(StopKind::Reset, Some(index as u32));
            stop.event = Some(event);
            Some(stop)
        }
        EventKind::Halt => {
            if event.detail.get("core").and_then(Value::as_u64) != Some(u64::from(core.0)) {
                return None;
            }
            if !ses.is_halted(core) {
                // The event pump can report a halt late, after the core was resumed: the
                // engine publishes a core's state before its halt event, so a core that
                // reads as running now has run again since this halt.
                return None;
            }
            let pc = ses.core_state(core).and_then(|c| c.pc);
            let index = watches.iter().position(|w| match w {
                Watch::Breakpoint { addresses } => pc.is_some_and(|pc| addresses.contains(&pc)),
                _ => false,
            });
            let kind = match index {
                Some(_) => StopKind::Breakpoint,
                None => match event.detail.pointer("/reason/kind").and_then(Value::as_str) {
                    Some("breakpoint") => StopKind::Breakpoint,
                    _ => StopKind::Halt,
                },
            };
            let mut stop = Stop::new(kind, index.map(|i| i as u32));
            stop.event = Some(event);
            Some(stop)
        }
        _ => None,
    }
}

pub(crate) async fn run_until(
    shared: Shared,
    ctx: Ctx,
    p: CoreRunUntil,
) -> ApiResult<Reply<RunOutcome>> {
    let ses = shared.session(p.session)?;
    let core = ses.core(p.core)?;
    let timeout = Duration::from_millis(u64::from(p.timeout_ms.min(MAX_TIMEOUT_MS)));
    // Another step or run on the session may have to finish first.
    let control = tokio::select! {
        control = ses.control.lock() => Some(control),
        () = ctx.cancel.cancelled() => None,
    };
    let (stop, elapsed) = if control.is_some() {
        let mut temps = TempBreakpoints::new(&ses, core);
        let result = run(&shared, &ses, core, &p, timeout, &mut temps, &ctx).await;
        temps.clear().await;
        result?
    } else {
        (Stop::new(StopKind::Cancelled, None), Duration::ZERO)
    };
    if ses.is_halted(core) {
        ses.drain_rtt().await;
    }

    let mut outcome = RunOutcome {
        stopped_by: stop.kind,
        condition: stop.condition,
        elapsed_ms: elapsed.as_millis() as u64,
        fault: None,
        rtt_match: stop.rtt_match,
        variable: stop.variable,
        rtt_tail: None,
    };
    let mut next = Vec::new();
    let place = ses
        .core_state(core)
        .filter(|_| ses.is_halted(core))
        .and_then(|c| c.pc)
        .map(|pc| ses.location(pc));
    let after = format_elapsed(elapsed);
    if matches!(stop.kind, StopKind::Rtt | StopKind::Variable) && place.is_some() {
        next.push(Next::new(
            "core.backtrace",
            json!({"session": ses.handle, "locals": true}),
            "See where the core stopped and its local variables.",
        ));
        next.push(Next::new(
            "core.resume",
            json!({"session": ses.handle}),
            "Let it run again.",
        ));
    }
    let summary = match stop.kind {
        StopKind::Fault => {
            let diagnosis = crate::fault::diagnose(&ses, core, false, 5).await;
            match diagnosis {
                Ok((d, s)) => {
                    outcome.fault = Some(crate::fault::brief(&d));
                    outcome.rtt_tail = crate::fault::rtt_tail(&d);
                    next.push(Next::new(
                        "fault.diagnose",
                        json!({"session": ses.handle}),
                        "The full diagnosis: registers, exception frame and call stack.",
                    ));
                    format!("Faulted after {after}. {s}")
                }
                Err(e) => format!("Faulted after {after} ({})", e.message),
            }
        }
        StopKind::Breakpoint => {
            next.push(Next::new(
                "core.backtrace",
                json!({"session": ses.handle, "locals": true}),
                "See the call stack and local variables here.",
            ));
            let which = stop
                .condition
                .map_or(String::new(), |i| format!(" (until[{i}])"));
            format!(
                "Stopped at a breakpoint{which} after {after}{}.",
                place
                    .as_ref()
                    .map_or(String::new(), |l| format!(", {}", whereabouts(l)))
            )
        }
        StopKind::Rtt => {
            let line = outcome.rtt_match.as_ref().map_or(String::new(), |l| {
                format!(": {:?}", brief(&Value::String(l.text.clone())))
            });
            outcome.rtt_tail = crate::rtt::tail(&ses, 5);
            format!(
                "RTT matched (until[{}]) after {after}{line}{}.",
                stop.condition.unwrap_or(0),
                place
                    .as_ref()
                    .map_or("; the core keeps running".to_owned(), |l| format!(
                        "; halted {}",
                        whereabouts(l)
                    ))
            )
        }
        StopKind::Variable => {
            let v = outcome.variable.as_ref();
            format!(
                "{} = {} after {after} (until[{}]){}.",
                v.map_or("", |v| v.name.as_str()),
                v.map_or(String::new(), |v| brief(&v.value)),
                stop.condition.unwrap_or(0),
                place
                    .as_ref()
                    .map_or("; the core keeps running".to_owned(), |l| format!(
                        "; halted {}",
                        whereabouts(l)
                    ))
            )
        }
        StopKind::Reset => format!("The target reset after {after}."),
        StopKind::Halt => format!(
            "The core halted after {after}{}, not at a requested condition: {}.",
            place
                .as_ref()
                .map_or(String::new(), |l| format!(" {}", whereabouts(l))),
            stop.event
                .as_ref()
                .map_or("unknown reason", |e| e.summary.as_str())
        ),
        StopKind::Cancelled => format!(
            "Cancelled after {after}, before a condition was met; {}.",
            match &place {
                Some(l) => format!("the core is halted {}", whereabouts(l)),
                None => "the core keeps running".to_owned(),
            }
        ),
        StopKind::Timeout => {
            outcome.rtt_tail = crate::rtt::tail(&ses, 5);
            next.push(Next::new(
                "rtt.summary",
                json!({"session": ses.handle, "since": format!("-{}s", elapsed.as_secs().max(1))}),
                "See what the firmware logged meanwhile.",
            ));
            match p.on_timeout {
                OnTimeout::Halt => format!(
                    "No condition was met within {after}; halted{}.",
                    place
                        .as_ref()
                        .map_or(String::new(), |l| format!(" {}", whereabouts(l)))
                ),
                OnTimeout::KeepRunning => {
                    format!("No condition was met within {after}; the core keeps running.")
                }
            }
        }
    };
    let mut reply = Reply::new(summary, outcome).with_state(ses.state());
    reply.next = next;
    Ok(reply)
}

fn format_elapsed(d: Duration) -> String {
    let ms = d.as_millis();
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", d.as_secs_f64())
    }
}

async fn run(
    shared: &Shared,
    ses: &Arc<Ses>,
    core: engine::CoreId,
    p: &CoreRunUntil,
    timeout: Duration,
    temps: &mut TempBreakpoints,
    ctx: &Ctx,
) -> ApiResult<(Stop, Duration)> {
    let caller = ctx.client.id;
    let began_us = now_us();
    // The caller controls the session now: the lease check before the call gave it control.
    // If it loses control while waiting (a person takes over, or the caller disconnects),
    // the wait ends at once, so the call never acts for a client that no longer controls
    // the core and never holds up the new holder's run control.
    let held = ses.lease_holder() == Some(caller);
    let watches = prepare(shared, ses, core, &p.until, temps).await?;
    let polls = watches
        .iter()
        .any(|w| matches!(w, Watch::Rtt { .. } | Watch::Variable { .. }));
    let mut rtt_cursor = ses.rtt_log.next_seq();
    let mut after = shared.events.latest();
    // Letting go of a held reset shows as a reset of its own, which is where the wait starts
    // rather than what it waits for.
    let mut releases_reset = ses.is_in_reset(core);
    if ses.is_halted(core) || releases_reset {
        ses.resuming(core);
        ses.engine.resume(core).await.map_err(engine_error)?;
    }
    let started = Instant::now();
    let deadline = started + timeout;
    let kinds = [
        EventKind::Halt,
        EventKind::Fault,
        EventKind::Reset,
        EventKind::ProbeDetached,
        EventKind::Lease,
    ];
    loop {
        if held && ses.lease_holder() != Some(caller) {
            let holder = ses
                .state()
                .controlled_by
                .unwrap_or_else(|| "nobody".to_owned());
            return Err(ApiError::new(
                dseg_api::ErrorKind::LeaseHeld,
                format!(
                    "run_until stopped waiting after {:.1} s: control of {} passed to {holder}",
                    started.elapsed().as_secs_f64(),
                    ses.handle
                ),
            )
            .hint("The core was left as it was. Reading still works; to run it again, wait until control is free or ask whoever holds it.")
            .next(Next::new(
                "lease.status",
                json!({"session": ses.handle}),
                "See who controls the session.",
            )));
        }
        if ctx.cancel.is_cancelled() {
            return Ok((Stop::new(StopKind::Cancelled, None), started.elapsed()));
        }
        let now = Instant::now();
        if now >= deadline {
            if p.on_timeout == OnTimeout::Halt && !ses.is_halted(core) {
                ses.expect_halt(core, HaltReason::Timeout);
                ses.engine.halt(core).await.map_err(engine_error)?;
            }
            return Ok((Stop::new(StopKind::Timeout, None), started.elapsed()));
        }
        let wait = if polls {
            CHECK_EVERY.min(deadline - now)
        } else {
            deadline - now
        };
        let event = tokio::select! {
            event = shared.events.wait(after, Some(ses.handle), &kinds, wait) => event,
            () = ctx.cancel.cancelled() => continue,
        };
        if let Some(event) = event {
            after = event.seq;
            if event.kind == EventKind::ProbeDetached {
                return Err(
                    ApiError::new(dseg_api::ErrorKind::ProbeDisconnected, event.summary)
                        .hint("Check the cable and the target's power, then open a new session."),
                );
            }
            // The event pump can report what happened before this call late, such as the
            // reset of a core.reset that has just returned. That is not what it waits for.
            if event.time_us < began_us {
                continue;
            }
            if event.kind == EventKind::Reset && std::mem::take(&mut releases_reset) {
                continue;
            }
            if let Some(stop) = classify(ses, core, &watches, event) {
                return Ok((stop, started.elapsed()));
            }
            continue;
        }
        if polls
            && let Some((stop, halt)) = check_running(ses, core, &watches, &mut rtt_cursor).await?
        {
            if halt && !ses.is_halted(core) {
                let condition = stop.condition.unwrap_or(0);
                let reason = match (&stop.rtt_match, &stop.variable) {
                    (Some(line), _) => HaltReason::RttMatch {
                        condition,
                        seq: Some(line.seq),
                    },
                    (None, Some(v)) => HaltReason::Condition {
                        condition,
                        expression: v.name.clone(),
                    },
                    (None, None) => HaltReason::Request,
                };
                ses.expect_halt(core, reason);
                ses.engine.halt(core).await.map_err(engine_error)?;
            }
            return Ok((stop, started.elapsed()));
        }
    }
}
