//! Source-level stepping built from instruction steps and temporary breakpoints, and the
//! temporary breakpoints themselves.

use std::sync::Arc;
use std::time::Duration;

use dbg_api::error::{ApiError, ApiResult, ErrorKind};
use dbg_api::methods::core::StepMode;
use dbg_api::methods::events::{Event, EventKind};
use dbg_api::state::Location;
use dbg_engine as engine;
use tokio::time::Instant;

use crate::convert::engine_error;
use crate::image::Image;
use crate::session::{Bp, Ses};
use crate::shared::Shared;

/// Most instructions one source step executes before giving up.
const MAX_INSTRUCTIONS: u32 = 20_000;

/// Longest one call of core.step may take.
const STEP_TIME: Duration = Duration::from_secs(10);

/// Breakpoints the server sets for its own use and clears when done.
pub(crate) struct TempBreakpoints {
    ses: Arc<Ses>,
    core: engine::CoreId,
    added: Vec<u64>,
}

impl TempBreakpoints {
    pub fn new(ses: &Arc<Ses>, core: engine::CoreId) -> Self {
        Self {
            ses: ses.clone(),
            core,
            added: Vec::new(),
        }
    }

    /// Sets a breakpoint at `address` unless one is already there.
    pub async fn add(&mut self, address: u64, shared: &Shared) -> ApiResult<()> {
        let exists = self
            .ses
            .breakpoints
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|b| b.address == address);
        if exists {
            return Ok(());
        }
        self.ses
            .engine
            .set_breakpoint(self.core, address)
            .await
            .map_err(|e| {
                let free = matches!(e, engine::Error::NoFreeComparator { .. });
                let e = engine_error(e);
                if free {
                    e.hint("This needs one free hardware breakpoint for a moment; clear one with breakpoint.clear, or step by instruction.")
                } else {
                    e
                }
            })?;
        self.ses
            .breakpoints
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(Bp {
                handle: shared.next_breakpoint(),
                address,
                location: Location::address(address),
                requested: format!("{address:#010x}"),
                condition: None,
                hit_count: None,
                hits: 0,
                temporary: true,
            });
        self.added.push(address);
        Ok(())
    }

    /// Clears the breakpoints this set.
    pub async fn clear(self) {
        for address in &self.added {
            let _ = self.ses.engine.clear_breakpoint(self.core, *address).await;
        }
        self.ses
            .breakpoints
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|b| !(b.temporary && self.added.contains(&b.address)));
    }
}

/// Waits for the next halt, fault or loss of the probe on a session after event `after`.
/// None when the deadline passes first.
///
/// A halt event for a core that is running now is passed over: the event pump can report
/// a halt late, after the core was resumed, and the engine publishes a core's state before
/// its halt event, so such a core has run again since that halt.
pub(crate) async fn wait_stop(
    shared: &Shared,
    ses: &Ses,
    mut after: u64,
    deadline: Instant,
) -> ApiResult<Option<Event>> {
    loop {
        let timeout = deadline.saturating_duration_since(Instant::now());
        let event = shared
            .events
            .wait(
                after,
                Some(ses.handle),
                &[EventKind::Halt, EventKind::Fault, EventKind::ProbeDetached],
                timeout,
            )
            .await;
        match event {
            Some(e) if e.kind == EventKind::ProbeDetached => {
                return Err(
                    ApiError::new(ErrorKind::ProbeDisconnected, e.summary.clone())
                        .hint("Check the cable and the target's power, then open a new session."),
                );
            }
            Some(e)
                if e.kind == EventKind::Halt
                    && e.detail
                        .get("core")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|c| u8::try_from(c).ok())
                        .is_some_and(|c| !ses.is_halted(engine::CoreId(c))) =>
            {
                after = e.seq;
            }
            other => return Ok(other),
        }
    }
}

async fn pc(ses: &Ses, core: engine::CoreId) -> ApiResult<u64> {
    let v = ses
        .engine
        .read_registers(core, vec![engine::Register::PC])
        .await
        .map_err(engine_error)?;
    Ok(v.first().map_or(0, |r| r.value))
}

async fn register(ses: &Ses, core: engine::CoreId, r: engine::Register) -> ApiResult<u64> {
    let v = ses
        .engine
        .read_registers(core, vec![r])
        .await
        .map_err(engine_error)?;
    Ok(v.first().map_or(0, |r| r.value))
}

/// How a source step ended.
pub(crate) enum Ended {
    /// It completed.
    Done,
    /// A breakpoint, fault or halt request stopped it first.
    Interrupted(Event),
}

/// Runs to `address` with a temporary breakpoint. Returns the stop event when the core
/// stopped somewhere else first.
async fn run_to(
    shared: &Shared,
    ses: &Arc<Ses>,
    core: engine::CoreId,
    address: u64,
    deadline: Instant,
) -> ApiResult<Option<Event>> {
    let mut temps = TempBreakpoints::new(ses, core);
    let result = async {
        temps.add(address, shared).await?;
        let after = shared.events.latest();
        ses.resuming(core);
        ses.engine.resume(core).await.map_err(engine_error)?;
        match wait_stop(shared, ses, after, deadline).await? {
            None => {
                ses.engine.halt(core).await.map_err(engine_error)?;
                Err(ApiError::new(
                    ErrorKind::Timeout,
                    format!("the step did not finish within {} s; the core is halted where it got to", STEP_TIME.as_secs()),
                )
                .hint("A loop or a wait may be in the way; set a breakpoint further on and use core.run_until."))
            }
            Some(e) => {
                let here = ses.core_state(core).and_then(|c| c.pc);
                Ok(if here == Some(address) { None } else { Some(e) })
            }
        }
    }
    .await;
    temps.clear().await;
    result
}

/// The function containing an address: its start and end.
fn function_range(image: &Image, address: u64) -> Option<(u64, u64)> {
    image
        .symbols
        .function_at(address)
        .map(|f| (f.address, f.address + f.size.max(1)))
}

/// One source line step, over or into calls.
async fn line_step(
    shared: &Shared,
    ses: &Arc<Ses>,
    image: &Arc<Image>,
    core: engine::CoreId,
    into: bool,
    deadline: Instant,
) -> ApiResult<Ended> {
    let start = pc(ses, core).await?;
    let start_line = image.symbols.line_at(start).map(|s| (s.file, s.line));
    let start_fn = function_range(image, start);
    let start_sp = register(ses, core, engine::Register::SP).await?;
    for _ in 0..MAX_INSTRUCTIONS {
        if Instant::now() >= deadline {
            return Err(ApiError::new(
                ErrorKind::Timeout,
                "the source step did not reach a new line in time; the core is halted where it got to",
            ));
        }
        let state = ses.engine.step(core).await.map_err(engine_error)?;
        if matches!(state.run, engine::RunState::LockedUp)
            || matches!(state.halt_reason, Some(engine::HaltReason::Fault { .. }))
        {
            return Ok(Ended::Done);
        }
        let here = match state.pc {
            Some(pc) => pc,
            None => pc(ses, core).await?,
        };
        let in_start_fn = start_fn.is_some_and(|(a, b)| here >= a && here < b);
        if !in_start_fn && start_fn.is_some() {
            let sp = register(ses, core, engine::Register::SP).await?;
            if sp < start_sp {
                // Entered a call.
                let has_lines = image.symbols.line_at(here).is_some_and(|s| s.line != 0);
                if into && has_lines {
                    let body = image
                        .symbols
                        .function_at(here)
                        .and_then(|f| image.symbols.resolve_location(&f.name).ok())
                        .and_then(|r| {
                            let (a, b) = function_range(image, here)?;
                            r.addresses.into_iter().find(|x| *x >= a && *x < b)
                        });
                    if let Some(body) = body
                        && body != here
                        && let Some(e) = run_to(shared, ses, core, body, deadline).await?
                    {
                        return Ok(Ended::Interrupted(e));
                    }
                    return Ok(Ended::Done);
                }
                let lr = register(ses, core, engine::Register::LR).await? & !1;
                if let Some(e) = run_to(shared, ses, core, lr, deadline).await? {
                    return Ok(Ended::Interrupted(e));
                }
                continue;
            }
            // Returned to the caller, which stops the step as a debugger's "next" does.
            return Ok(Ended::Done);
        }
        let Some(span) = image.symbols.line_at(here) else {
            continue;
        };
        if span.line == 0 {
            continue;
        }
        let same_line = start_line
            .as_ref()
            .is_some_and(|(f, l)| *f == span.file && *l == span.line)
            && in_start_fn;
        if !same_line && span.start == here && span.is_stmt {
            return Ok(Ended::Done);
        }
    }
    Err(ApiError::new(
        ErrorKind::Timeout,
        format!(
            "no new source line within {MAX_INSTRUCTIONS} instructions; the core is halted where it got to"
        ),
    ))
}

/// Runs until the current function returns to its caller.
async fn step_out(
    shared: &Shared,
    ses: &Arc<Ses>,
    image: &Arc<Image>,
    core: engine::CoreId,
    deadline: Instant,
) -> ApiResult<Ended> {
    let unwound = crate::symbolic::unwind(ses, image, core, 2).await?;
    let Some(caller) = unwound.frames.get(1) else {
        return Err(ApiError::new(
            ErrorKind::OutOfRange,
            "the current function has no caller to return to",
        )
        .hint(
            unwound
                .note
                .unwrap_or_else(|| "The stack could not be unwound past this frame.".into()),
        ));
    };
    let return_to = caller.pc;
    let start_sp = register(ses, core, engine::Register::SP).await?;
    loop {
        if let Some(e) = run_to(shared, ses, core, return_to, deadline).await? {
            return Ok(Ended::Interrupted(e));
        }
        // Recursion: the same return address can be hit by a deeper call returning.
        let sp = register(ses, core, engine::Register::SP).await?;
        if sp > start_sp {
            return Ok(Ended::Done);
        }
    }
}

/// core.step: steps a halted core. Returns where it went and how many steps completed.
pub(crate) async fn step(
    shared: &Shared,
    ses: &Arc<Ses>,
    core: engine::CoreId,
    mode: StepMode,
    count: u32,
) -> ApiResult<(u64, u64, u32, Option<Event>)> {
    if !ses.is_halted(core) {
        return Err(ses.must_halt(core, "stepping"));
    }
    let _control = ses.control.lock().await;
    let from = pc(ses, core).await?;
    let deadline = Instant::now() + STEP_TIME;
    let image = match mode {
        StepMode::Instruction => None,
        _ => Some(ses.require_image("stepping by source line").map_err(|e| {
            e.hint("Load the ELF with session.load_image, or step by machine instruction with mode \"instruction\".")
        })?),
    };
    let mut done = 0;
    let mut interrupted = None;
    while done < count {
        let ended = match (&image, mode) {
            (_, StepMode::Instruction) | (None, _) => {
                let state = ses.engine.step(core).await.map_err(engine_error)?;
                if matches!(state.halt_reason, Some(engine::HaltReason::Fault { .. })) {
                    done += 1;
                    break;
                }
                Ended::Done
            }
            (Some(image), StepMode::Over) => {
                line_step(shared, ses, image, core, false, deadline).await?
            }
            (Some(image), StepMode::Into) => {
                line_step(shared, ses, image, core, true, deadline).await?
            }
            (Some(image), StepMode::Out) => step_out(shared, ses, image, core, deadline).await?,
        };
        match ended {
            Ended::Done => done += 1,
            Ended::Interrupted(e) => {
                interrupted = Some(e);
                break;
            }
        }
    }
    let to = pc(ses, core).await?;
    Ok((from, to, done, interrupted))
}
