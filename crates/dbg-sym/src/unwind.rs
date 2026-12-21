//! Call stack unwinding with `.debug_frame` call frame information: through Cortex-M
//! exception frames, and on RISC-V harts.

use gimli::{CfaRule, RegisterRule, UnwindSection};

use crate::eval::read_word;
use crate::regs::{LR, PC, RISCV_RA, RISCV_SP, SP};
use crate::{Memory, Registers, Symbols};

/// One physical frame of the call stack: a function activation, before inlined calls
/// are expanded (see [`Symbols::frames_at`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The frame's program counter: the current instruction for the innermost frame and
    /// for a frame an exception interrupted, the return address for the others.
    pub pc: u64,
    /// The address to look up source and variables with: `pc`, or for frames that made a
    /// call, an address inside the call instruction, so that the line is the call's.
    pub lookup_pc: u64,
    /// Registers as they were in this frame; callers' scratch registers are unknown.
    pub regs: Registers,
    /// The canonical frame address (the stack pointer before the call), when known.
    pub cfa: Option<u64>,
    /// The exception that interrupted this frame, such as `"HardFault"`, when the next
    /// frame in is an exception handler.
    pub interrupted_by: Option<String>,
}

/// The result of unwinding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unwound {
    /// Frames, innermost first.
    pub frames: Vec<Frame>,
    /// Whether unwinding reached the bottom of the stack (a zero or reset-value return
    /// address) rather than stopping early.
    pub complete: bool,
    /// Why unwinding stopped early, when it did.
    pub note: Option<String>,
}

/// The name of a Cortex-M exception number, as IPSR holds it.
pub fn exception_name(number: u32) -> String {
    match number {
        0 => "Thread mode".into(),
        1 => "Reset".into(),
        2 => "NMI".into(),
        3 => "HardFault".into(),
        4 => "MemManage".into(),
        5 => "BusFault".into(),
        6 => "UsageFault".into(),
        7 => "SecureFault".into(),
        11 => "SVCall".into(),
        12 => "DebugMonitor".into(),
        14 => "PendSV".into(),
        15 => "SysTick".into(),
        n if n >= 16 => format!("IRQ {}", n - 16),
        n => format!("exception {n}"),
    }
}

/// Whether a return address is an `EXC_RETURN` value: returning from an exception.
fn is_exc_return(address: u64) -> bool {
    (0xFFFF_FF00..0xFFFF_FFFF).contains(&address) && address & 1 == 1
}

const MAX_FRAMES: usize = 64;

impl Symbols {
    /// Unwinds the call stack from a halted core's registers, at most `max_frames` deep
    /// (64 when 0). The registers' [`arch`](Registers::arch) decides how.
    ///
    /// Uses `.debug_frame`; a function without call frame information is assumed to be a
    /// leaf that has not touched the stack, which holds for the innermost frame and for
    /// the frame an exception interrupted, and stops unwinding elsewhere.
    pub fn unwind(&self, regs: &Registers, mem: &mut dyn Memory, max_frames: usize) -> Unwound {
        let max_frames = if max_frames == 0 {
            MAX_FRAMES
        } else {
            max_frames
        };
        if regs.arch.is_riscv() {
            return self.unwind_riscv(regs, mem, max_frames);
        }
        let mut frames: Vec<Frame> = Vec::new();
        let mut regs = regs.clone();
        let mut exact_pc = true;
        let mut interrupted_by: Option<String> = None;
        let mut ctx = Box::new(gimli::UnwindContext::<usize>::new());
        let bases = gimli::BaseAddresses::default();
        loop {
            let Some(pc) = regs.pc().map(|p| p & !1) else {
                return stopped(frames, "the program counter is not known");
            };
            if frames.len() >= max_frames {
                return stopped(frames, &format!("stopped after {max_frames} frames"));
            }
            let lookup_pc = if exact_pc { pc } else { pc.saturating_sub(1) };
            let mut frame = Frame {
                pc,
                lookup_pc,
                regs: regs.clone(),
                cfa: None,
                interrupted_by: interrupted_by.take(),
            };

            // The caller's registers: callee-saved ones keep their values unless the
            // call frame information says where they were saved.
            let mut caller = Registers {
                xpsr: regs.xpsr,
                msp: regs.msp,
                psp: regs.psp,
                ..Registers::default()
            };
            for r in 4..=11u16 {
                caller.set_dwarf(r, regs.dwarf(r));
            }
            for s in 16..32 {
                caller.fp[s] = regs.fp[s];
            }

            let row = self.index.debug_frame.as_ref().and_then(|section| {
                section
                    .unwind_info_for_address(
                        &bases,
                        &mut ctx,
                        lookup_pc,
                        gimli::DebugFrame::cie_from_offset,
                    )
                    .ok()
                    .cloned()
            });
            let (cfa, return_address) = match row {
                Some(row) => {
                    let cfa = match row.cfa() {
                        CfaRule::RegisterAndOffset { register, offset } => {
                            regs.dwarf(register.0).map(|v| (v as i64 + offset) as u64)
                        }
                        CfaRule::Expression(_) => None,
                    };
                    let Some(cfa) = cfa else {
                        frames.push(frame);
                        return stopped(frames, "the call frame address could not be computed");
                    };
                    let mut lr_rule_seen = false;
                    for (register, rule) in row.registers() {
                        let r = register.0;
                        let value = rule_value(rule, r, cfa, &regs, mem, 4);
                        if r == LR {
                            lr_rule_seen = true;
                        }
                        caller.set_dwarf(r, value);
                    }
                    let return_address = if lr_rule_seen {
                        caller.core[usize::from(LR)]
                    } else {
                        regs.core[usize::from(LR)]
                    };
                    (cfa, return_address)
                }
                None => {
                    let leaf_ok = frames.is_empty() || frame.interrupted_by.is_some();
                    let known = self.function_at(pc).is_some();
                    if !leaf_ok {
                        let why = if known {
                            format!("no call frame information for {:#010x}", pc)
                        } else {
                            format!("{pc:#010x} is not in any known function")
                        };
                        frames.push(frame);
                        return stopped(frames, &why);
                    }
                    let Some(sp) = regs.sp() else {
                        frames.push(frame);
                        return stopped(frames, "the stack pointer is not known");
                    };
                    (sp, regs.core[usize::from(LR)])
                }
            };
            frame.cfa = Some(cfa);
            let handler_ipsr = frame.regs.xpsr.map(|x| x & 0x1FF);
            frames.push(frame);

            let Some(return_address) = return_address.map(u64::from) else {
                return stopped(frames, "the return address is not known");
            };
            if return_address == 0 || return_address == 0xFFFF_FFFF {
                return Unwound {
                    frames,
                    complete: true,
                    note: None,
                };
            }
            caller.core[usize::from(SP)] = Some(cfa as u32);

            if is_exc_return(return_address) {
                // Leaving an exception handler: the interrupted context is in the frame the
                // hardware pushed on the stack the EXC_RETURN value names.
                let process_stack = return_address & 0b100 != 0;
                let extended = return_address & 0b1_0000 == 0;
                let frame_address = if process_stack {
                    regs.psp.map(u64::from)
                } else {
                    Some(cfa)
                };
                let Some(frame_address) = frame_address else {
                    return stopped(frames, "the process stack pointer is not known");
                };
                let mut words = [0u8; 32];
                if let Err(e) = mem.read(frame_address, &mut words) {
                    return stopped(frames, &format!("could not read the exception frame: {e}"));
                }
                let word = |i: usize| {
                    u32::from_le_bytes(words[i * 4..i * 4 + 4].try_into().unwrap_or_default())
                };
                let mut interrupted = caller.clone();
                for (i, r) in [0u16, 1, 2, 3, 12, LR, PC].into_iter().enumerate() {
                    interrupted.set_dwarf(r, Some(u64::from(word(i))));
                }
                let xpsr = word(7);
                interrupted.xpsr = Some(xpsr);
                if extended {
                    let mut fp = [0u8; 64];
                    if mem.read(frame_address + 32, &mut fp).is_ok() {
                        for s in 0..16 {
                            interrupted.fp[s] = Some(u32::from_le_bytes(
                                fp[s * 4..s * 4 + 4].try_into().unwrap_or_default(),
                            ));
                        }
                    }
                }
                let size = if extended { 0x68 } else { 0x20 };
                let aligned = if xpsr & (1 << 9) != 0 { 4 } else { 0 };
                let sp = (frame_address + size + aligned) as u32;
                interrupted.core[usize::from(SP)] = Some(sp);
                if process_stack {
                    interrupted.psp = Some(sp);
                } else {
                    interrupted.msp = Some(sp);
                }
                interrupted_by = Some(exception_name(handler_ipsr.unwrap_or(0)));
                regs = interrupted;
                exact_pc = true;
            } else {
                caller.core[usize::from(PC)] = Some((return_address & !1) as u32);
                // The caller's stack pointer is at or above ours; anything else is a
                // corrupt stack or a loop.
                let ours = frames.last().and_then(|f| f.regs.sp());
                if ours.is_some_and(|s| cfa < s) {
                    return stopped(
                        frames,
                        "the stack pointer went down while unwinding; the stack may be corrupt",
                    );
                }
                if frames.len() >= 2 {
                    let prev = &frames[frames.len() - 2];
                    if prev.cfa == Some(cfa) && prev.pc == return_address & !1 {
                        return stopped(frames, "unwinding is looping; the stack may be corrupt");
                    }
                }
                regs = caller;
                exact_pc = false;
            }
        }
    }
}

impl Symbols {
    /// [`unwind`](Self::unwind) on a RISC-V hart. A trap does not stack a frame in
    /// hardware, so unwinding stops at a trap handler that has no call frame information
    /// for its entry, as hand-written trap vectors do not.
    fn unwind_riscv(&self, regs: &Registers, mem: &mut dyn Memory, max_frames: usize) -> Unwound {
        let word = regs.arch.word_bytes();
        let mut frames: Vec<Frame> = Vec::new();
        let mut regs = regs.clone();
        let mut exact_pc = true;
        let mut ctx = Box::new(gimli::UnwindContext::<usize>::new());
        let bases = gimli::BaseAddresses::default();
        loop {
            let Some(pc) = regs.pc() else {
                return stopped(frames, "the program counter is not known");
            };
            if frames.len() >= max_frames {
                return stopped(frames, &format!("stopped after {max_frames} frames"));
            }
            // A call is 2 or 4 bytes long, so the byte before a return address is in it.
            let lookup_pc = if exact_pc { pc } else { pc.saturating_sub(1) };
            let mut frame = Frame {
                pc,
                lookup_pc,
                regs: regs.clone(),
                cfa: None,
                interrupted_by: None,
            };

            // The caller's registers: the calling convention keeps gp, tp, s0-s11 and
            // fs0-fs11 across a call unless the call frame information says where they
            // were saved.
            let mut caller = Registers::new(regs.arch);
            for r in [3u16, 4, 8, 9].into_iter().chain(18..=27) {
                caller.set_dwarf(r, regs.dwarf(r));
                caller.set_dwarf(r + 32, regs.dwarf(r + 32));
            }

            let row = self.index.debug_frame.as_ref().and_then(|section| {
                section
                    .unwind_info_for_address(
                        &bases,
                        &mut ctx,
                        lookup_pc,
                        gimli::DebugFrame::cie_from_offset,
                    )
                    .ok()
                    .cloned()
            });
            let (cfa, return_address) = match row {
                Some(row) => {
                    let cfa = match row.cfa() {
                        CfaRule::RegisterAndOffset { register, offset } => regs
                            .dwarf(register.0)
                            .map(|v| (v as i64).wrapping_add(*offset) as u64),
                        CfaRule::Expression(_) => None,
                    };
                    let Some(cfa) = cfa else {
                        frames.push(frame);
                        return stopped(frames, "the call frame address could not be computed");
                    };
                    let mut ra_rule_seen = false;
                    for (register, rule) in row.registers() {
                        let r = register.0;
                        let value = rule_value(rule, r, cfa, &regs, mem, word);
                        ra_rule_seen |= r == RISCV_RA;
                        caller.set_dwarf(r, value);
                    }
                    let return_address = if ra_rule_seen {
                        caller.dwarf(RISCV_RA)
                    } else {
                        regs.dwarf(RISCV_RA)
                    };
                    (cfa, return_address)
                }
                None => {
                    if !frames.is_empty() {
                        let why = if self.function_at(pc).is_some() {
                            format!("no call frame information for {pc:#010x}")
                        } else {
                            format!("{pc:#010x} is not in any known function")
                        };
                        frames.push(frame);
                        return stopped(frames, &why);
                    }
                    let Some(sp) = regs.sp() else {
                        frames.push(frame);
                        return stopped(frames, "the stack pointer is not known");
                    };
                    (sp, regs.dwarf(RISCV_RA))
                }
            };
            frame.cfa = Some(cfa);
            frames.push(frame);

            let Some(return_address) = return_address else {
                return stopped(frames, "the return address is not known");
            };
            if return_address == 0 {
                return Unwound {
                    frames,
                    complete: true,
                    note: None,
                };
            }
            // The caller's stack pointer is at or above ours; anything else is a corrupt
            // stack or a loop.
            let ours = frames.last().and_then(|f| f.regs.sp());
            if ours.is_some_and(|s| cfa < s) {
                return stopped(
                    frames,
                    "the stack pointer went down while unwinding; the stack may be corrupt",
                );
            }
            if frames.len() >= 2 {
                let prev = &frames[frames.len() - 2];
                if prev.cfa == Some(cfa) && prev.pc == return_address {
                    return stopped(frames, "unwinding is looping; the stack may be corrupt");
                }
            }
            caller.set_dwarf(RISCV_SP, Some(cfa));
            caller.riscv_pc = Some(return_address);
            regs = caller;
            exact_pc = false;
        }
    }
}

/// The caller's value of register `r` under a call frame information `rule`, for a frame
/// whose canonical frame address is `cfa`; registers saved on the stack are `word` bytes.
fn rule_value(
    rule: &RegisterRule<usize>,
    r: u16,
    cfa: u64,
    regs: &Registers,
    mem: &mut dyn Memory,
    word: usize,
) -> Option<u64> {
    match rule {
        RegisterRule::Undefined => None,
        RegisterRule::SameValue => regs.dwarf(r),
        RegisterRule::Offset(n) => read_word(mem, (cfa as i64).wrapping_add(*n) as u64, word).ok(),
        RegisterRule::ValOffset(n) => Some((cfa as i64).wrapping_add(*n) as u64),
        RegisterRule::Register(other) => regs.dwarf(other.0),
        _ => None,
    }
}

fn stopped(frames: Vec<Frame>, why: &str) -> Unwound {
    Unwound {
        frames,
        complete: false,
        note: Some(why.to_owned()),
    }
}
