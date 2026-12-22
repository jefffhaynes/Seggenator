//! Fault diagnosis: the engine's decoded fault registers and exception frame, with source
//! locations, the call stack before the exception, and the last RTT lines.

use std::sync::Arc;

use dseg_api::error::ApiResult;
use dseg_api::methods::core::RttTail;
use dseg_api::methods::fault::{
    Diagnosis, ExceptionFrame, FaultAddress, FaultBrief, FaultCause, FaultRegisters,
};
use dseg_api::values::{Addr, Word};
use dseg_engine as engine;

use crate::convert::{engine_error, fault_name};
use crate::rtt::tail;
use crate::session::Ses;

/// HFSR.FORCED: a configurable fault escalated to HardFault.
const HFSR_FORCED: u32 = 1 << 30;

/// The configurable fault a CFSR value records, for an escalated HardFault.
fn escalated_from(cfsr: u32) -> Option<String> {
    if cfsr & 0xFFFF_0000 != 0 {
        Some("UsageFault".into())
    } else if cfsr & 0x0000_FF00 != 0 {
        Some("BusFault".into())
    } else if cfsr & 0x0000_00FF != 0 {
        Some("MemManage".into())
    } else {
        None
    }
}

/// Diagnoses the fault on a halted core.
pub(crate) async fn diagnose(
    ses: &Arc<Ses>,
    core: engine::CoreId,
    backtrace: bool,
    rtt_lines: u32,
) -> ApiResult<(Diagnosis, String)> {
    if !ses.is_halted(core) {
        return Err(ses.must_halt(core, "fault diagnosis"));
    }
    ses.drain_rtt().await;
    let report = ses
        .engine
        .diagnose_fault(core)
        .await
        .map_err(engine_error)?;
    let faulted = report.fault.is_some() || report.locked_up;
    let exception = if report.locked_up {
        Some("Lockup".to_owned())
    } else {
        report.fault.map(|f| fault_name(f).to_owned())
    };
    let escalated = match report.fault {
        Some(engine::FaultKind::HardFault) if report.registers.hfsr & HFSR_FORCED != 0 => {
            escalated_from(report.registers.cfsr)
        }
        _ => None,
    };
    let causes: Vec<FaultCause> = report
        .causes
        .iter()
        .map(|c| FaultCause {
            code: c.name.clone(),
            description: c.description.clone(),
        })
        .collect();
    let fault_address = report
        .registers
        .mmfar
        .or(report.registers.bfar)
        .map(|a| FaultAddress {
            address: Addr(a),
            points_to: ses.points_to(a),
        });
    let location = report.frame.as_ref().map(|f| ses.location(u64::from(f.pc)));
    let frame = report.frame.as_ref().map(|f| ExceptionFrame {
        stack: match f.stack {
            engine::StackKind::Main => "main".into(),
            engine::StackKind::Process => "process".into(),
        },
        sp: Addr(f.address),
        r0: Word(f.r0),
        r1: Word(f.r1),
        r2: Word(f.r2),
        r3: Word(f.r3),
        r12: Word(f.r12),
        lr: Word(f.lr),
        pc: Word(f.pc),
        xpsr: Word(f.xpsr),
        fp_context: f.fp_context,
    });
    let r = &report.registers;
    let registers = Some(FaultRegisters {
        cfsr: Some(Word(r.cfsr)),
        hfsr: Some(Word(r.hfsr)),
        mmfar: r.mmfar.map(|a| Word(a as u32)),
        bfar: r.bfar.map(|a| Word(a as u32)),
        sfsr: r.sfsr.map(Word),
        sfar: r.sfar.map(|a| Word(a as u32)),
    });

    let mut frames = Vec::new();
    let mut note = None;
    if backtrace {
        match ses.image() {
            Some(image) => match crate::symbolic::backtrace(ses, &image, core, 16, false).await {
                Ok((all, _)) => {
                    // The stack as it was before the exception: from the interrupted frame.
                    let start = all
                        .iter()
                        .position(|f| f.interrupted_by.is_some())
                        .unwrap_or(0);
                    frames = all.into_iter().skip(start).collect::<Vec<_>>();
                    for (i, f) in frames.iter_mut().enumerate() {
                        f.index = i as u32;
                    }
                }
                Err(e) => note = Some(format!("no call stack: {}", e.message)),
            },
            None => note = Some("no call stack: load the ELF with session.load_image".to_owned()),
        }
    }
    let rtt_tail = tail(ses, rtt_lines.min(20) as usize);

    let summary = if faulted {
        let mut s = exception.clone().unwrap_or_else(|| "Fault".into());
        if let Some(from) = &escalated {
            s.push_str(&format!(" (escalated from {from})"));
        }
        if !causes.is_empty() {
            let what: Vec<String> = causes
                .iter()
                .map(|c| format!("{} ({})", c.description, c.code))
                .collect();
            s.push_str(&format!(": {}", what.join("; ")));
        }
        if let Some(l) = &location {
            s.push_str(&format!(", {}", crate::symbolic::whereabouts(l)));
        }
        if let Some(caller) = frames.get(1) {
            s.push_str(&format!(", called from {}", caller.location));
        }
        if let Some(a) = &fault_address {
            s.push_str(&format!("; faulting address {}", a.address));
            if let Some(p) = &a.points_to {
                s.push_str(&format!(" <{p}>"));
            }
        }
        s
    } else {
        format!(
            "Core {} is not in a fault. {}",
            core.0,
            if report.summary.is_empty() {
                String::new()
            } else {
                report.summary.clone()
            }
        )
        .trim()
        .to_owned()
    };
    let mut summary = summary;
    if let Some(n) = note {
        summary.push_str(&format!(" ({n})"));
    }
    Ok((
        Diagnosis {
            faulted,
            exception: if faulted { exception } else { None },
            escalated_from: escalated,
            causes,
            fault_address,
            location,
            frame,
            registers,
            backtrace: frames,
            rtt_tail,
        },
        summary,
    ))
}

/// A fault in brief, from a diagnosis.
pub(crate) fn brief(d: &Diagnosis) -> FaultBrief {
    FaultBrief {
        exception: d.exception.clone().unwrap_or_else(|| "Fault".into()),
        causes: d.causes.iter().map(|c| c.code.clone()).collect(),
        location: d.location.clone(),
    }
}

/// The RTT tail of a diagnosis, if any, for run_until's answer.
pub(crate) fn rtt_tail(d: &Diagnosis) -> Option<RttTail> {
    d.rtt_tail.clone()
}
