//! Source-level stepping built from instruction steps and temporary breakpoints, and the
//! temporary breakpoints themselves.

use std::sync::Arc;
use std::time::Duration;

use dseg_api::error::{ApiError, ApiResult, ErrorKind};
use dseg_api::methods::core::StepMode;
use dseg_api::methods::events::{Event, EventKind};
use dseg_api::state::Location;
use dseg_engine as engine;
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
        let _changing = self.ses.breakpoint_changes.lock().await;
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

    /// Clears the breakpoints this set, except those a client has set at the same address
    /// since, which are the client's now.
    pub async fn clear(self) {
        let _changing = self.ses.breakpoint_changes.lock().await;
        let mut gone = Vec::new();
        self.ses
            .breakpoints
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|b| {
                let ours = b.temporary && self.added.contains(&b.address);
                if ours {
                    gone.push(b.address);
                }
                !ours
            });
        for address in gone {
            let _ = self.ses.engine.clear_breakpoint(self.core, address).await;
        }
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

/// Runs until the core is back at `address` with the stack pointer at `sp` or above it:
/// until a call made with the stack pointer at `sp` returns. A deeper call of the same
/// function can return to the same address first, with the stack pointer lower.
async fn run_back(
    shared: &Shared,
    ses: &Arc<Ses>,
    core: engine::CoreId,
    address: u64,
    sp: u64,
    deadline: Instant,
) -> ApiResult<Option<Event>> {
    loop {
        if let Some(e) = run_to(shared, ses, core, address, deadline).await? {
            return Ok(Some(e));
        }
        if register(ses, core, engine::Register::SP).await? >= sp {
            return Ok(None);
        }
    }
}

/// Where the call that the instruction at `from` just made returns to, or None when that
/// instruction was not a call. A call leaves the address after itself in the link
/// register; it does not move the stack pointer.
async fn call_returns_to(
    ses: &Ses,
    core: engine::CoreId,
    riscv: bool,
    from: u64,
) -> ApiResult<Option<u64>> {
    let after_call = |link: u64| {
        let back = link & !1;
        (back == from + 2 || back == from + 4).then_some(back)
    };
    let link = register(ses, core, engine::Register::LR).await?;
    if let Some(back) = after_call(link) {
        return Ok(Some(back));
    }
    // RISC-V has a second link register by convention, t0.
    if riscv && let Ok(t0) = "t0".parse() {
        return Ok(after_call(register(ses, core, t0).await?));
    }
    Ok(None)
}

/// Whether a function is a piece of its caller that the compiler moved out of line:
/// GCC's switch helpers for ARMv6-M, which return past a table that follows the call, and
/// the register save and restore routines of RISC-V, which run before a function has a
/// frame and after it has given it up. They follow no calling convention, so they are
/// stepped through rather than run to their return address.
fn is_out_of_line_piece(function: &str) -> bool {
    ["__gnu_thumb1_case_", "__riscv_save_", "__riscv_restore_"]
        .iter()
        .any(|prefix| function.starts_with(prefix))
}

/// A function's name without the suffix GCC gives the part of it that rarely runs, which
/// it places away from the rest.
fn without_cold(function: &str) -> &str {
    function.split(".cold").next().unwrap_or(function)
}

fn has_line(image: &Image, address: u64) -> bool {
    image.symbols.line_at(address).is_some_and(|s| s.line != 0)
}

/// Finishes a step into the function whose first instruction the core is halted at: runs
/// to its first line, past the instructions that set up its frame.
async fn enter_function(
    shared: &Shared,
    ses: &Arc<Ses>,
    image: &Arc<Image>,
    core: engine::CoreId,
    entry: u64,
    deadline: Instant,
) -> ApiResult<Ended> {
    let body = image.symbols.function_at(entry).and_then(|f| {
        let end = f.address + f.size.max(1);
        let places = image.symbols.resolve_location(&f.name).ok()?;
        places
            .addresses
            .into_iter()
            .find(|a| *a >= f.address && *a < end)
    });
    if let Some(body) = body
        && body != entry
        && let Some(e) = run_to(shared, ses, core, body, deadline).await?
    {
        return Ok(Ended::Interrupted(e));
    }
    Ok(Ended::Done)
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
    let riscv = crate::symbolic::core_arch(ses, core) != dseg_sym::Arch::CortexM;
    let start = pc(ses, core).await?;
    let start_line = image.symbols.line_at(start).map(|s| (s.file, s.line));
    let start_fn = image.symbols.function_at(start);
    // A function the step runs over stops it if a client's breakpoint is on its first
    // instruction: the core is halted there already, so the breakpoint cannot halt it.
    let stops_here = async |address| {
        !into
            && ses.breakpoint_at(address).is_some()
            && crate::pump::breakpoint_counts(ses, core, address).await
    };
    let mut from = start;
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
        let mut here = match state.pc {
            Some(pc) => pc,
            None => pc(ses, core).await?,
        };
        let stepped = std::mem::replace(&mut from, here);
        let mut function = image.symbols.function_at(here);
        if function
            .as_ref()
            .is_some_and(|f| is_out_of_line_piece(&f.name))
        {
            continue;
        }

        let jumped = here < stepped || here > stepped + 4;
        if jumped && let Some(back) = call_returns_to(ses, core, riscv, stepped).await? {
            if into && has_line(image, here) {
                return enter_function(shared, ses, image, core, here, deadline).await;
            }
            if stops_here(here).await {
                return Ok(Ended::Done);
            }
            let sp = register(ses, core, engine::Register::SP).await?;
            if let Some(e) = run_back(shared, ses, core, back, sp, deadline).await? {
                return Ok(Ended::Interrupted(e));
            }
            here = back;
            from = back;
            function = image.symbols.function_at(here);
        }

        let inside = match (&start_fn, &function) {
            (None, _) => true,
            (Some(start), Some(now)) => {
                start.address == now.address || without_cold(&start.name) == without_cold(&now.name)
            }
            (Some(_), None) => false,
        };
        if !inside {
            if function.is_some_and(|f| f.address == here) {
                // Left through a jump to another function's start: a tail call, or a trap.
                if riscv
                    && let Ok(mepc) = "mepc".parse()
                    && register(ses, core, mepc).await? == stepped
                {
                    return Ok(Ended::Done);
                }
                if into && has_line(image, here) {
                    return enter_function(shared, ses, image, core, here, deadline).await;
                }
                if stops_here(here).await {
                    return Ok(Ended::Done);
                }
                // The function it jumped to returns to this one's caller.
                let back = register(ses, core, engine::Register::LR).await? & !1;
                if image.symbols.function_at(back.saturating_sub(1)).is_some() {
                    let sp = register(ses, core, engine::Register::SP).await?;
                    if let Some(e) = run_back(shared, ses, core, back, sp, deadline).await? {
                        return Ok(Ended::Interrupted(e));
                    }
                }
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
            .is_some_and(|(f, l)| *f == span.file && *l == span.line);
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
    // The unwinder gives the caller's stack pointer as it is after the return, which is
    // the same as now in a function that has no stack frame.
    let sp = caller.regs.sp().unwrap_or(0);
    match run_back(shared, ses, core, caller.pc, sp, deadline).await? {
        Some(e) => Ok(Ended::Interrupted(e)),
        None => Ok(Ended::Done),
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
