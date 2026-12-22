//! core.* and fault.diagnose.

use dseg_api::api::Ctx;
use dseg_api::error::{ApiError, ApiResult};
use dseg_api::methods::core::{
    Backtrace, CoreBacktrace, CoreHalt, CoreRegisters, CoreReset, CoreResume, CoreStep,
    CoreWriteRegister, Halted, Register, RegisterWritten, Registers, ResetDone, ResetMode, Resumed,
    StepMode, Stepped,
};
use dseg_api::methods::fault::{Diagnosis, FaultDiagnose};
use dseg_api::reply::{Next, Reply};
use dseg_api::state::RunState;
use dseg_api::values::{Addr, RegValue};
use dseg_engine as engine;
use serde_json::json;

use super::sid;
use crate::convert::engine_error;
use crate::shared::Shared;

pub(crate) async fn halt(shared: Shared, _ctx: Ctx, p: CoreHalt) -> ApiResult<Reply<Halted>> {
    let ses = shared.session(p.session)?;
    let core = ses.core(p.core)?;
    let was_running = !ses.is_halted(core);
    if was_running {
        ses.engine.halt(core).await.map_err(engine_error)?;
        ses.drain_rtt().await;
    }
    let state = ses.state();
    let at = state.pc.as_ref().map_or(String::new(), |l| {
        format!(" {}", crate::symbolic::whereabouts(l))
    });
    let summary = if was_running {
        format!("Halted core {}{at}.", core.0)
    } else {
        format!("Core {} was already halted{at}.", core.0)
    };
    let faulted = matches!(state.halt_reason, Some(dseg_api::HaltReason::Fault { .. }))
        || state.run == RunState::LockedUp;
    let mut reply = Reply::new(summary, Halted { was_running }).with_state(state);
    if faulted {
        reply = reply.next(Next::new(
            "fault.diagnose",
            json!({"session": sid(&ses)}),
            "It is in a fault: decode it.",
        ));
    }
    reply = reply
        .next(Next::new(
            "core.backtrace",
            json!({"session": sid(&ses), "core": core.0, "locals": true}),
            "See where it is and the local variables.",
        ))
        .next(Next::new(
            "core.resume",
            json!({"session": sid(&ses), "core": core.0}),
            "Let it run again.",
        ));
    Ok(reply)
}

pub(crate) async fn resume(shared: Shared, _ctx: Ctx, p: CoreResume) -> ApiResult<Reply<Resumed>> {
    let ses = shared.session(p.session)?;
    let core = ses.core(p.core)?;
    let was_halted = ses.is_halted(core);
    let was_in_reset = ses.is_in_reset(core);
    let latest = shared.events.latest();
    if was_halted || was_in_reset {
        ses.resuming(core);
        ses.engine.resume(core).await.map_err(engine_error)?;
    }
    let summary = if was_in_reset {
        "Let go of the reset; the target runs.".to_owned()
    } else if was_halted {
        format!("Resumed core {}.", core.0)
    } else {
        format!("Core {} was already running.", core.0)
    };
    Ok(Reply::new(summary, Resumed { was_halted })
        .with_state(ses.state())
        .next(Next::new(
            "events.wait",
            json!({"session": sid(&ses), "kinds": ["halt", "fault"], "after": latest, "timeout_ms": 10000}),
            "Wait for it to stop: a breakpoint, a fault or a halt.",
        )))
}

pub(crate) async fn step(shared: Shared, _ctx: Ctx, p: CoreStep) -> ApiResult<Reply<Stepped>> {
    let ses = shared.session(p.session)?;
    let core = ses.core(p.core)?;
    if p.count == 0 || p.count > 1000 {
        return Err(ApiError::invalid_params(format!(
            "count is {}; it must be 1 to 1000",
            p.count
        )));
    }
    let (from, to, steps, interrupted) =
        crate::stepping::step(&shared, &ses, core, p.mode, p.count).await?;
    let from = ses.location(from);
    let to = ses.location(to);
    let what = match p.mode {
        StepMode::Over => "line",
        StepMode::Into => "line (into calls)",
        StepMode::Out => "return",
        StepMode::Instruction => "instruction",
    };
    let mut summary = if steps == 1 {
        format!("Stepped one {what}: from {from} to {to}.")
    } else {
        format!("Stepped {steps} × {what}: from {from} to {to}.")
    };
    if let Some(e) = &interrupted {
        summary.push_str(&format!(" Stopped early: {}.", e.summary));
    }
    let faulted = matches!(
        ses.state().halt_reason,
        Some(dseg_api::HaltReason::Fault { .. })
    );
    let mut reply = Reply::new(summary, Stepped { from, to, steps }).with_state(ses.state());
    if faulted {
        reply = reply.next(Next::new(
            "fault.diagnose",
            json!({"session": sid(&ses)}),
            "The step faulted: decode it.",
        ));
    }
    reply = reply.next(Next::new(
        "core.step",
        json!({"session": sid(&ses), "core": core.0, "mode": p.mode}),
        "Step again.",
    ));
    Ok(reply)
}

pub(crate) async fn reset(shared: Shared, _ctx: Ctx, p: CoreReset) -> ApiResult<Reply<ResetDone>> {
    let ses = shared.session(p.session)?;
    let kind = match p.mode {
        ResetMode::Run => engine::ResetKind::Run,
        ResetMode::Halt => engine::ResetKind::Halt,
        ResetMode::Hold => engine::ResetKind::Hold,
    };
    let report = ses
        .engine
        .reset_from(kind, p.vector_table.map(|a| a.0))
        .await
        .map_err(engine_error)?;
    let state = ses.state();
    let at_pc = state
        .pc
        .as_ref()
        .map_or(String::new(), |l| format!(", {l}"));
    let summary = match (p.mode, report.restarted_from) {
        (ResetMode::Run, Some(table)) => format!(
            "Started the program again from its vector table at {table:#x} without a reset, \
             which would close the {}'s debug access; it runs. Memory and peripherals keep \
             their state.",
            ses.chip().name
        ),
        (_, Some(table)) => format!(
            "Started the program again from its vector table at {table:#x} without a reset, \
             which would close the {}'s debug access, and halted it at its entry point{at_pc}. \
             Memory and peripherals keep their state.",
            ses.chip().name
        ),
        (ResetMode::Run, None) => "Reset the target; it runs.".to_owned(),
        (ResetMode::Halt, None) => {
            format!("Reset the target and halted it at the reset vector{at_pc}.")
        }
        (ResetMode::Hold, None) => {
            "The target is held in reset until the next reset or resume.".to_owned()
        }
    };
    let done = ResetDone {
        mode: p.mode,
        restarted_from: report.restarted_from.map(Addr),
    };
    let mut reply = Reply::new(summary, done).with_state(state);
    if p.mode == ResetMode::Halt {
        reply = reply.next(Next::new(
            "core.run_until",
            json!({"session": sid(&ses), "until": [{"breakpoint": "main"}]}),
            "Run to main.",
        ));
    }
    Ok(reply)
}

pub(crate) async fn registers(
    shared: Shared,
    _ctx: Ctx,
    p: CoreRegisters,
) -> ApiResult<Reply<Registers>> {
    let ses = shared.session(p.session)?;
    let core = ses.core(p.core)?;
    if !ses.is_halted(core) {
        return Err(ses.must_halt(core, "reading registers"));
    }
    let values = match &p.names {
        Some(names) if !names.is_empty() => {
            let hint = if ses.is_riscv(core) {
                "Registers are x0-x31 by ABI name (zero, ra, sp, gp, tp, t0-t6, s0-s11, a0-a7), pc, f0-f31 where the hart has floating point, and CSRs by name (mstatus, mcause, mepc) or as csr0x342."
            } else {
                "Registers are r0-r12, sp, lr, pc, xpsr, msp, psp, primask, basepri, faultmask, control, fpscr and s0-s31."
            };
            let mut wanted = Vec::new();
            for n in names {
                let r: engine::Register = n.trim().to_ascii_lowercase().parse().map_err(|_| {
                    ApiError::invalid_params(format!("`{n}` is not a register name")).hint(hint)
                })?;
                wanted.push(r);
            }
            ses.engine.read_registers(core, wanted).await
        }
        _ => ses.engine.read_all_registers(core).await,
    }
    .map_err(engine_error)?;
    let registers: Vec<Register> = values
        .iter()
        .map(|v| Register {
            name: v.register.to_string(),
            value: RegValue(v.value),
            points_to: ses.points_to(v.value),
        })
        .collect();
    let pick = |n: &str| registers.iter().find(|r| r.name == n);
    let mut summary = format!("{} registers of core {}", registers.len(), core.0);
    if let Some(pc) = pick("pc") {
        summary.push_str(&format!("; pc {}", pc.value));
        if let Some(p) = &pc.points_to {
            summary.push_str(&format!(" <{p}>"));
        }
    }
    if let Some(sp) = pick("sp") {
        summary.push_str(&format!(", sp {}", sp.value));
    }
    summary.push('.');
    Ok(Reply::new(summary, Registers { registers }).with_state(ses.state()))
}

pub(crate) async fn write_register(
    shared: Shared,
    _ctx: Ctx,
    p: CoreWriteRegister,
) -> ApiResult<Reply<RegisterWritten>> {
    let ses = shared.session(p.session)?;
    let core = ses.core(p.core)?;
    if !ses.is_halted(core) {
        return Err(ses.must_halt(core, "writing a register"));
    }
    let register: engine::Register =
        p.name.trim().to_ascii_lowercase().parse().map_err(|_| {
            ApiError::invalid_params(format!("`{}` is not a register name", p.name))
        })?;
    let old = ses
        .engine
        .read_registers(core, vec![register])
        .await
        .map_err(engine_error)?
        .first()
        .map_or(0, |v| v.value);
    ses.engine
        .write_register(core, register, p.value.0)
        .await
        .map_err(engine_error)?;
    Ok(Reply::new(
        format!("{register} was {:#010x}, now {}.", old, p.value),
        RegisterWritten {
            name: register.to_string(),
            old: RegValue(old),
            new: p.value,
        },
    )
    .with_state(ses.state()))
}

pub(crate) async fn backtrace(
    shared: Shared,
    _ctx: Ctx,
    p: CoreBacktrace,
) -> ApiResult<Reply<Backtrace>> {
    let ses = shared.session(p.session)?;
    let core = ses.core(p.core)?;
    if !ses.is_halted(core) {
        return Err(ses.must_halt(core, "a backtrace"));
    }
    let image = ses.require_image("a backtrace")?;
    let max = p.max_frames.clamp(1, 64) as usize;
    let (frames, unwound) = crate::symbolic::backtrace(&ses, &image, core, max, p.locals).await?;
    let complete = unwound.complete && frames.len() < max;
    let mut summary = frames
        .iter()
        .map(|f| f.location.to_string())
        .collect::<Vec<_>>()
        .join(" ← ");
    if summary.is_empty() {
        summary = "No frames.".into();
    }
    if !complete {
        summary.push_str(" (incomplete)");
    }
    let note = unwound.note.clone();
    let mut reply = Reply::new(
        summary,
        Backtrace {
            frames,
            complete,
            note,
        },
    )
    .with_state(ses.state());
    if !p.locals {
        reply = reply.next(Next::new(
            "core.backtrace",
            json!({"session": sid(&ses), "core": core.0, "locals": true}),
            "Include each frame's local variables.",
        ));
    }
    reply = reply.next(Next::new(
        "var.inspect",
        json!({"session": sid(&ses), "expression": "<variable>", "frame": 0}),
        "Look at one variable in full.",
    ));
    Ok(reply)
}

pub(crate) async fn diagnose(
    shared: Shared,
    _ctx: Ctx,
    p: FaultDiagnose,
) -> ApiResult<Reply<Diagnosis>> {
    let ses = shared.session(p.session)?;
    let core = ses.core(p.core)?;
    let (diagnosis, summary) = crate::fault::diagnose(&ses, core, p.backtrace, p.rtt_lines).await?;
    let faulted = diagnosis.faulted;
    let mut reply = Reply::new(summary, diagnosis).with_state(ses.state());
    if faulted {
        reply = if ses.image().is_some() {
            reply.next(Next::new(
                "core.backtrace",
                json!({"session": sid(&ses), "locals": true}),
                "See the local variables of each frame.",
            ))
        } else {
            reply.next(Next::new(
                "session.load_image",
                json!({"session": sid(&ses), "path": "<path to firmware.elf>"}),
                "Load the firmware's ELF to see the faulting function, line and call stack.",
            ))
        };
        reply = reply.next(Next::new(
            "rtt.query",
            json!({"session": sid(&ses), "query": "before:last-fault,2s"}),
            "Read what the firmware logged just before.",
        ));
    }
    Ok(reply)
}
