//! Decoding Cortex-M faults: the fault status registers and the stacked exception frame.
//!
//! When a fault exception is taken, the core pushes R0-R3, R12, LR, the return address
//! and xPSR onto the active stack (plus S0-S15 and FPSCR when the FP context is live) and
//! puts an `EXC_RETURN` value in LR. [`read_fault`] reads the status registers, finds the
//! frame through `EXC_RETURN` and the stack pointers, and reports the instruction that
//! faulted and the stack pointer as it was before the exception.
//!
//! Not handled yet: the additional state context ARMv8-M pushes when a Secure exception
//! interrupts Non-secure code, and lazy FP stacking details beyond the frame size.

use super::{Arch, CoreRegister, CortexM, regs};
use crate::Result;
use crate::memory::MemoryAccess;

/// One cause bit of a fault status register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FaultCause {
    /// Register the bit lives in: `MMFSR`, `BFSR`, `UFSR`, `HFSR` or `SFSR`.
    pub register: &'static str,
    /// The bit's architectural name, such as `DIVBYZERO`.
    pub name: &'static str,
    /// What it means, in plain words.
    pub description: &'static str,
}

const fn cause(
    register: &'static str,
    name: &'static str,
    description: &'static str,
) -> FaultCause {
    FaultCause {
        register,
        name,
        description,
    }
}

/// `CFSR` bits, by bit position.
const CFSR_CAUSES: &[(u32, FaultCause)] = &[
    (
        0,
        cause(
            "MMFSR",
            "IACCVIOL",
            "instruction fetch from a location the MPU or execute-never attribute forbids",
        ),
    ),
    (
        1,
        cause(
            "MMFSR",
            "DACCVIOL",
            "data access to a location the MPU forbids",
        ),
    ),
    (
        3,
        cause(
            "MMFSR",
            "MUNSTKERR",
            "MemManage fault while unstacking on exception return",
        ),
    ),
    (
        4,
        cause(
            "MMFSR",
            "MSTKERR",
            "MemManage fault while stacking on exception entry",
        ),
    ),
    (
        5,
        cause(
            "MMFSR",
            "MLSPERR",
            "MemManage fault during lazy floating-point state preservation",
        ),
    ),
    (
        8,
        cause("BFSR", "IBUSERR", "bus error on an instruction fetch"),
    ),
    (
        9,
        cause(
            "BFSR",
            "PRECISERR",
            "precise bus error on a data access; BFAR holds the address",
        ),
    ),
    (
        10,
        cause(
            "BFSR",
            "IMPRECISERR",
            "imprecise bus error: the stacked PC is after the faulting store",
        ),
    ),
    (
        11,
        cause(
            "BFSR",
            "UNSTKERR",
            "bus error while unstacking on exception return",
        ),
    ),
    (
        12,
        cause(
            "BFSR",
            "STKERR",
            "bus error while stacking on exception entry, often a stack overflow",
        ),
    ),
    (
        13,
        cause(
            "BFSR",
            "LSPERR",
            "bus error during lazy floating-point state preservation",
        ),
    ),
    (16, cause("UFSR", "UNDEFINSTR", "undefined instruction")),
    (
        17,
        cause(
            "UFSR",
            "INVSTATE",
            "invalid execution state, usually a branch to an address with bit 0 clear",
        ),
    ),
    (
        18,
        cause(
            "UFSR",
            "INVPC",
            "invalid EXC_RETURN value or integrity check failure on exception return",
        ),
    ),
    (
        19,
        cause(
            "UFSR",
            "NOCP",
            "coprocessor or FPU instruction while that coprocessor is disabled",
        ),
    ),
    (
        20,
        cause(
            "UFSR",
            "STKOF",
            "stack pointer went below its limit register",
        ),
    ),
    (
        24,
        cause(
            "UFSR",
            "UNALIGNED",
            "unaligned access with alignment checking enabled",
        ),
    ),
    (
        25,
        cause(
            "UFSR",
            "DIVBYZERO",
            "integer division by zero with the trap enabled",
        ),
    ),
];

const HFSR_CAUSES: &[(u32, FaultCause)] = &[
    (
        1,
        cause("HFSR", "VECTTBL", "bus error reading the vector table"),
    ),
    (
        30,
        cause(
            "HFSR",
            "FORCED",
            "a configurable fault escalated to HardFault because its handler is disabled or could not run",
        ),
    ),
    (
        31,
        cause(
            "HFSR",
            "DEBUGEVT",
            "a debug event (such as BKPT) occurred with halting debug disabled",
        ),
    ),
];

const SFSR_CAUSES: &[(u32, FaultCause)] = &[
    (
        0,
        cause(
            "SFSR",
            "INVEP",
            "Non-secure code branched to a Secure address that is not a valid entry point",
        ),
    ),
    (
        1,
        cause(
            "SFSR",
            "INVIS",
            "integrity signature check failed on exception return",
        ),
    ),
    (
        2,
        cause(
            "SFSR",
            "INVER",
            "invalid exception return from Non-secure state",
        ),
    ),
    (
        3,
        cause("SFSR", "AUVIOL", "Non-secure access to a Secure address"),
    ),
    (
        4,
        cause(
            "SFSR",
            "INVTRAN",
            "branch from Secure to Non-secure without a state-changing instruction",
        ),
    ),
    (
        5,
        cause(
            "SFSR",
            "LSPERR",
            "SAU or IDAU violation during lazy FP state preservation",
        ),
    ),
    (
        7,
        cause(
            "SFSR",
            "LSERR",
            "error during lazy FP state activation or deactivation",
        ),
    ),
];

const MMARVALID: u32 = 1 << 7;
const BFARVALID: u32 = 1 << 15;
const SFARVALID: u32 = 1 << 6;

/// The kind of fault exception, from the exception number in IPSR.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FaultKind {
    /// Exception 3.
    HardFault,
    /// Exception 4.
    MemManage,
    /// Exception 5.
    BusFault,
    /// Exception 6.
    UsageFault,
    /// Exception 7 (ARMv8-M with the Security Extension).
    SecureFault,
}

impl FaultKind {
    /// The fault for an exception number, if it is one.
    pub fn from_exception(number: u16) -> Option<Self> {
        Some(match number {
            3 => FaultKind::HardFault,
            4 => FaultKind::MemManage,
            5 => FaultKind::BusFault,
            6 => FaultKind::UsageFault,
            7 => FaultKind::SecureFault,
            _ => return None,
        })
    }

    /// Name as Arm writes it, such as `UsageFault`.
    pub fn as_str(self) -> &'static str {
        match self {
            FaultKind::HardFault => "HardFault",
            FaultKind::MemManage => "MemManage",
            FaultKind::BusFault => "BusFault",
            FaultKind::UsageFault => "UsageFault",
            FaultKind::SecureFault => "SecureFault",
        }
    }
}

/// The fault status registers of a core.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FaultRegisters {
    /// Configurable fault status: MMFSR in bits 7:0, BFSR in 15:8, UFSR in 31:16.
    pub cfsr: u32,
    /// HardFault status.
    pub hfsr: u32,
    /// MemManage fault address; meaningful only when `MMFSR.MMARVALID` is set.
    pub mmfar: u32,
    /// BusFault address; meaningful only when `BFSR.BFARVALID` is set.
    pub bfar: u32,
    /// Secure fault status, on cores with the Security Extension.
    pub sfsr: Option<u32>,
    /// Secure fault address, on cores with the Security Extension.
    pub sfar: Option<u32>,
}

impl FaultRegisters {
    /// Every cause bit set in the registers, HardFault causes first.
    pub fn causes(&self) -> Vec<FaultCause> {
        let mut out = Vec::new();
        let mut collect = |value: u32, table: &[(u32, FaultCause)]| {
            out.extend(
                table
                    .iter()
                    .filter(|(bit, _)| value & (1 << bit) != 0)
                    .map(|(_, c)| *c),
            );
        };
        collect(self.hfsr, HFSR_CAUSES);
        collect(self.cfsr, CFSR_CAUSES);
        if let Some(sfsr) = self.sfsr {
            collect(sfsr, SFSR_CAUSES);
        }
        out
    }

    /// The MemManage fault address, when the hardware marked it valid.
    pub fn mem_manage_address(&self) -> Option<u32> {
        (self.cfsr & MMARVALID != 0).then_some(self.mmfar)
    }

    /// The BusFault address, when the hardware marked it valid.
    pub fn bus_fault_address(&self) -> Option<u32> {
        (self.cfsr & BFARVALID != 0).then_some(self.bfar)
    }

    /// The SecureFault address, when the hardware marked it valid.
    pub fn secure_fault_address(&self) -> Option<u32> {
        match (self.sfsr, self.sfar) {
            (Some(sfsr), Some(sfar)) if sfsr & SFARVALID != 0 => Some(sfar),
            _ => None,
        }
    }

    /// Whether any fault status bit is set.
    pub fn any(&self) -> bool {
        self.cfsr != 0 || self.hfsr & !(1 << 31) != 0 || self.sfsr.is_some_and(|s| s != 0)
    }
}

/// Which stack an exception frame was pushed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StackKind {
    /// The main stack (MSP), used by handlers and by threads that do not use PSP.
    Main,
    /// The process stack (PSP), used by RTOS threads.
    Process,
}

/// The registers a core pushed on exception entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExceptionFrame {
    /// Address of the frame on the stack.
    pub address: u32,
    /// Stack the frame is on.
    pub stack: StackKind,
    /// Stacked R0 to R3.
    pub r0_r3: [u32; 4],
    /// Stacked R12.
    pub r12: u32,
    /// Stacked LR: the return address of the function that was running.
    pub lr: u32,
    /// Stacked return address: the faulting instruction for precise faults.
    pub pc: u32,
    /// Stacked xPSR.
    pub xpsr: u32,
    /// Whether the frame includes S0-S15 and FPSCR.
    pub fp_context: bool,
    /// The stack pointer before the exception was taken.
    pub sp_before: u32,
}

/// Everything the core reports about a fault it is handling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FaultState {
    /// Active exception number from IPSR; 0 in Thread mode.
    pub exception: u16,
    /// The fault being handled, when the active exception is a fault.
    pub kind: Option<FaultKind>,
    /// The status registers.
    pub registers: FaultRegisters,
    /// `EXC_RETURN` from LR, when the core is in a handler and LR holds one.
    pub exc_return: Option<u32>,
    /// The stacked frame, when `EXC_RETURN` identifies one.
    pub frame: Option<ExceptionFrame>,
}

/// `EXC_RETURN` values have their top byte set to 0xFF.
fn is_exc_return(lr: u32) -> bool {
    lr >> 24 == 0xFF
}

/// Reads the fault state of a halted core.
pub fn read_fault<M: MemoryAccess>(core: &mut CortexM<M>, arch: Arch) -> Result<FaultState> {
    let xpsr = core.read_core_reg(CoreRegister::Xpsr)?;
    let exception = (xpsr & 0x1FF) as u16;
    let mut registers = FaultRegisters::default();
    let mem = core.memory();
    if arch.has_main_extension() {
        let mut block = [0u32; 5];
        // CFSR, HFSR, DFSR, MMFAR and BFAR are consecutive words.
        mem.read_block_u32(u64::from(regs::CFSR), &mut block)?;
        registers.cfsr = block[0];
        registers.hfsr = block[1];
        registers.mmfar = block[3];
        registers.bfar = block[4];
    } else {
        // ARMv6-M and ARMv8-M Baseline have no configurable fault status registers.
        registers.hfsr = 0;
    }
    if arch == Arch::V8MMain {
        let sfsr = mem.read_u32(u64::from(regs::SFSR))?;
        let sfar = mem.read_u32(u64::from(regs::SFAR))?;
        registers.sfsr = Some(sfsr);
        registers.sfar = Some(sfar);
    }

    let lr = core.read_core_reg(CoreRegister::Lr)?;
    let (exc_return, frame) = if exception != 0 && is_exc_return(lr) {
        (Some(lr), Some(read_frame(core, lr)?))
    } else {
        (None, None)
    };
    Ok(FaultState {
        exception,
        kind: FaultKind::from_exception(exception),
        registers,
        exc_return,
        frame,
    })
}

/// Reads the frame that `exc_return` describes.
pub fn read_frame<M: MemoryAccess>(
    core: &mut CortexM<M>,
    exc_return: u32,
) -> Result<ExceptionFrame> {
    // EXC_RETURN bit 2 (SPSEL): the frame is on PSP. Bit 4 (FType) clear: FP context stacked.
    let stack = if exc_return & (1 << 2) != 0 {
        StackKind::Process
    } else {
        StackKind::Main
    };
    let sp = core.read_core_reg(match stack {
        StackKind::Main => CoreRegister::Msp,
        StackKind::Process => CoreRegister::Psp,
    })?;
    let fp_context = exc_return & (1 << 4) == 0;
    let mut words = [0u32; 8];
    core.memory().read_block_u32(u64::from(sp), &mut words)?;
    let xpsr = words[7];
    let frame_size: u32 = if fp_context { 0x68 } else { 0x20 };
    // xPSR bit 9: the core added a word of padding to align the frame to 8 bytes.
    let padding = if xpsr & (1 << 9) != 0 { 4 } else { 0 };
    Ok(ExceptionFrame {
        address: sp,
        stack,
        r0_r3: [words[0], words[1], words[2], words[3]],
        r12: words[4],
        lr: words[5],
        pc: words[6],
        xpsr,
        fp_context,
        sp_before: sp.wrapping_add(frame_size + padding),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn causes_are_listed_with_hardfault_first() {
        let regs = FaultRegisters {
            cfsr: (1 << 25) | (1 << 9) | BFARVALID,
            hfsr: 1 << 30,
            bfar: 0x4000_1000,
            ..Default::default()
        };
        let names: Vec<&str> = regs.causes().iter().map(|c| c.name).collect();
        assert_eq!(names, ["FORCED", "PRECISERR", "DIVBYZERO"]);
        assert_eq!(regs.bus_fault_address(), Some(0x4000_1000));
        assert_eq!(regs.mem_manage_address(), None);
        assert!(regs.any());
        assert!(!FaultRegisters::default().any());
    }

    #[test]
    fn exception_numbers_name_faults() {
        assert_eq!(FaultKind::from_exception(6), Some(FaultKind::UsageFault));
        assert_eq!(FaultKind::from_exception(11), None);
    }
}
