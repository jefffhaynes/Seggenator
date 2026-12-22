//! Cortex-M run control and core-register access (ARMv6-M, ARMv7-M, ARMv8-M).
//!
//! [`CortexM`] drives one core through the memory-mapped debug registers of its System
//! Control Space. The submodules cover the rest of the core's debug features:
//!
//! - [`fpb`]: hardware breakpoints in the Flash Patch and Breakpoint unit.
//! - [`dwt`]: data watchpoints in the Data Watchpoint and Trace unit.
//! - [`fault`]: decoding the fault status registers and the stacked exception frame.

use std::time::{Duration, Instant};

use crate::memory::MemoryAccess;
use crate::{Error, Result};

pub mod dwt;
pub mod fault;
pub mod fpb;

/// Addresses of the System Control Space registers used for debug.
pub mod regs {
    /// CPU identification.
    pub const CPUID: u32 = 0xE000_ED00;
    /// Interrupt control and state.
    pub const ICSR: u32 = 0xE000_ED04;
    /// Vector table offset.
    pub const VTOR: u32 = 0xE000_ED08;
    /// Application interrupt and reset control.
    pub const AIRCR: u32 = 0xE000_ED0C;
    /// Configurable fault status (MMFSR, BFSR and UFSR).
    pub const CFSR: u32 = 0xE000_ED28;
    /// HardFault status.
    pub const HFSR: u32 = 0xE000_ED2C;
    /// Debug fault status: why the core last entered debug state.
    pub const DFSR: u32 = 0xE000_ED30;
    /// MemManage fault address.
    pub const MMFAR: u32 = 0xE000_ED34;
    /// BusFault address.
    pub const BFAR: u32 = 0xE000_ED38;
    /// Auxiliary fault status (implementation defined).
    pub const AFSR: u32 = 0xE000_ED3C;
    /// Coprocessor access control.
    pub const CPACR: u32 = 0xE000_ED88;
    /// Secure fault status (ARMv8-M with the Security Extension).
    pub const SFSR: u32 = 0xE000_EDE4;
    /// Secure fault address (ARMv8-M with the Security Extension).
    pub const SFAR: u32 = 0xE000_EDE8;
    /// Debug halting control and status.
    pub const DHCSR: u32 = 0xE000_EDF0;
    /// Debug core register selector.
    pub const DCRSR: u32 = 0xE000_EDF4;
    /// Debug core register data.
    pub const DCRDR: u32 = 0xE000_EDF8;
    /// Debug exception and monitor control.
    pub const DEMCR: u32 = 0xE000_EDFC;
    /// Media and FP feature register 0: non-zero when a floating-point unit is present.
    pub const MVFR0: u32 = 0xE000_EF40;
}

/// Key that must accompany every write to `DHCSR`.
pub const DHCSR_DBGKEY: u32 = 0xA05F << 16;
/// `DHCSR.C_DEBUGEN`: halting debug enabled.
pub const DHCSR_C_DEBUGEN: u32 = 1 << 0;
/// `DHCSR.C_HALT`: request halt.
pub const DHCSR_C_HALT: u32 = 1 << 1;
/// `DHCSR.C_STEP`: single step.
pub const DHCSR_C_STEP: u32 = 1 << 2;
/// `DHCSR.C_MASKINTS`: mask interrupts while stepping.
pub const DHCSR_C_MASKINTS: u32 = 1 << 3;
/// `DHCSR.S_REGRDY`: the last `DCRSR` transfer has completed.
pub const DHCSR_S_REGRDY: u32 = 1 << 16;
/// `DHCSR.S_HALT`: the core is halted.
pub const DHCSR_S_HALT: u32 = 1 << 17;
/// `DHCSR.S_SLEEP`: the core is sleeping.
pub const DHCSR_S_SLEEP: u32 = 1 << 18;
/// `DHCSR.S_LOCKUP`: the core is locked up.
pub const DHCSR_S_LOCKUP: u32 = 1 << 19;
/// `DHCSR.S_RETIRE_ST`: an instruction retired since the last read.
pub const DHCSR_S_RETIRE_ST: u32 = 1 << 24;
/// `DHCSR.S_RESET_ST`: the core was reset since the last read.
pub const DHCSR_S_RESET_ST: u32 = 1 << 25;
/// `DCRSR.REGWnR`: write the selected register from `DCRDR`.
pub const DCRSR_REGWNR: u32 = 1 << 16;
/// `DEMCR.VC_CORERESET`: halt on reset.
pub const DEMCR_VC_CORERESET: u32 = 1 << 0;
/// `DEMCR.TRCENA`: enables the DWT and ITM units.
pub const DEMCR_TRCENA: u32 = 1 << 24;
/// `AIRCR` write key.
pub const AIRCR_VECTKEY: u32 = 0x05FA << 16;
/// `AIRCR.SYSRESETREQ`: request a system reset.
pub const AIRCR_SYSRESETREQ: u32 = 1 << 2;

/// `xPSR.T`: Thumb state, which must always be set on Cortex-M.
pub const XPSR_THUMB: u32 = 1 << 24;

/// `BKPT 0xAB`: a semihosting call, with the operation in R0 and its argument in R1.
const SEMIHOSTING_BKPT: u16 = 0xBEAB;

/// Whether a Thumb halfword is a `BKPT` instruction (any immediate).
fn is_bkpt(halfword: u16) -> bool {
    halfword & 0xFF00 == 0xBE00
}

/// `DFSR` bits: why the core entered debug state. The register is write-one-to-clear.
pub mod dfsr {
    /// Halt request or single step.
    pub const HALTED: u32 = 1 << 0;
    /// Breakpoint: a `BKPT` instruction or an FPB comparator.
    pub const BKPT: u32 = 1 << 1;
    /// DWT watchpoint or other DWT debug event.
    pub const DWTTRAP: u32 = 1 << 2;
    /// Vector catch.
    pub const VCATCH: u32 = 1 << 3;
    /// External debug request (`EDBGRQ`), for example from another core.
    pub const EXTERNAL: u32 = 1 << 4;
    /// Every defined bit.
    pub const ALL: u32 = 0x1F;
}

/// Vector catch bits in `DEMCR`: exceptions that halt the core on entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct VectorCatch(pub u32);

impl VectorCatch {
    /// Core reset.
    pub const CORE_RESET: Self = Self(1 << 0);
    /// MemManage fault.
    pub const MEM_MANAGE: Self = Self(1 << 4);
    /// UsageFault caused by a coprocessor access.
    pub const NO_COPROCESSOR: Self = Self(1 << 5);
    /// UsageFault caused by a checking error (alignment, division by zero).
    pub const CHECK_ERROR: Self = Self(1 << 6);
    /// UsageFault caused by a state error (invalid state, undefined instruction).
    pub const STATE_ERROR: Self = Self(1 << 7);
    /// BusFault.
    pub const BUS_FAULT: Self = Self(1 << 8);
    /// Fault during exception entry or return.
    pub const INTERRUPT_ERROR: Self = Self(1 << 9);
    /// HardFault.
    pub const HARD_FAULT: Self = Self(1 << 10);
    /// SecureFault (ARMv8-M with the Security Extension).
    pub const SECURE_FAULT: Self = Self(1 << 11);
    /// Every fault, but not reset. ARMv6-M implements only the HardFault bit; writes to
    /// the others are ignored there.
    pub const ALL_FAULTS: Self = Self(0xFF0);
    /// Every bit this type defines.
    const MASK: u32 = 0xFF1;

    /// Whether every bit of `other` is set.
    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for VectorCatch {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// Core registers reachable through `DCRSR`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[allow(missing_docs)]
pub enum CoreRegister {
    R0,
    R1,
    R2,
    R3,
    R4,
    R5,
    R6,
    R7,
    R8,
    R9,
    R10,
    R11,
    R12,
    /// The current stack pointer.
    Sp,
    Lr,
    /// The debug return address: where execution resumes.
    Pc,
    Xpsr,
    /// Main stack pointer.
    Msp,
    /// Process stack pointer.
    Psp,
    /// Exception mask register (bit 0).
    Primask,
    /// Base priority mask. Not on ARMv6-M or ARMv8-M Baseline.
    Basepri,
    /// Fault mask. Not on ARMv6-M or ARMv8-M Baseline.
    Faultmask,
    /// Control register: stack selection, privilege and FP context.
    Control,
    /// Floating-point status and control. Only on cores with an FPU.
    Fpscr,
    /// Single-precision floating-point register S0 to S31. Only on cores with an FPU.
    S(u8),
}

/// `DCRSR.REGSEL` of the register that packs CONTROL, FAULTMASK, BASEPRI and PRIMASK.
const SEL_SPECIAL: u32 = 0x14;
const SEL_FPSCR: u32 = 0x21;
const SEL_S0: u32 = 0x40;

impl CoreRegister {
    /// R0 to R12 in order.
    pub const GENERAL: [CoreRegister; 13] = [
        CoreRegister::R0,
        CoreRegister::R1,
        CoreRegister::R2,
        CoreRegister::R3,
        CoreRegister::R4,
        CoreRegister::R5,
        CoreRegister::R6,
        CoreRegister::R7,
        CoreRegister::R8,
        CoreRegister::R9,
        CoreRegister::R10,
        CoreRegister::R11,
        CoreRegister::R12,
    ];

    /// Every register of a core: the base set, the special registers the architecture has,
    /// and FPSCR with S0 to S31 when the core has an FPU.
    pub fn all(arch: Arch, has_fpu: bool) -> Vec<CoreRegister> {
        use CoreRegister::*;
        let mut list: Vec<CoreRegister> = Self::GENERAL.to_vec();
        list.extend([Sp, Lr, Pc, Xpsr, Msp, Psp, Primask]);
        if arch.has_main_extension() {
            list.extend([Basepri, Faultmask]);
        }
        list.push(Control);
        if has_fpu {
            list.push(Fpscr);
            list.extend((0..32).map(S));
        }
        list
    }

    /// The `DCRSR.REGSEL` value that reaches the register.
    pub fn selector(self) -> u32 {
        use CoreRegister::*;
        match self {
            R0 => 0,
            R1 => 1,
            R2 => 2,
            R3 => 3,
            R4 => 4,
            R5 => 5,
            R6 => 6,
            R7 => 7,
            R8 => 8,
            R9 => 9,
            R10 => 10,
            R11 => 11,
            R12 => 12,
            Sp => 13,
            Lr => 14,
            Pc => 15,
            Xpsr => 16,
            Msp => 17,
            Psp => 18,
            Primask | Basepri | Faultmask | Control => SEL_SPECIAL,
            Fpscr => SEL_FPSCR,
            S(n) => SEL_S0 + u32::from(n & 0x1F),
        }
    }

    /// For registers packed into the special-register word, the bit position of their byte.
    fn packed_shift(self) -> Option<u32> {
        match self {
            CoreRegister::Primask => Some(0),
            CoreRegister::Basepri => Some(8),
            CoreRegister::Faultmask => Some(16),
            CoreRegister::Control => Some(24),
            _ => None,
        }
    }

    /// Lowercase name, as debuggers and GDB use it: `r0`, `sp`, `xpsr`, `s12`.
    pub fn name(self) -> String {
        use CoreRegister::*;
        match self {
            S(n) => format!("s{n}"),
            Sp => "sp".into(),
            Lr => "lr".into(),
            Pc => "pc".into(),
            Xpsr => "xpsr".into(),
            Msp => "msp".into(),
            Psp => "psp".into(),
            Primask => "primask".into(),
            Basepri => "basepri".into(),
            Faultmask => "faultmask".into(),
            Control => "control".into(),
            Fpscr => "fpscr".into(),
            general => format!("r{}", general.selector()),
        }
    }
}

impl std::fmt::Display for CoreRegister {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name())
    }
}

impl std::str::FromStr for CoreRegister {
    type Err = Error;

    /// Parses a register name, case-insensitively. Accepts the aliases `r13` (sp), `r14`
    /// (lr), `r15` (pc) and `psr` (xpsr).
    fn from_str(s: &str) -> Result<Self> {
        use CoreRegister::*;
        let lower = s.trim().to_ascii_lowercase();
        let named = match lower.as_str() {
            "sp" | "r13" => Some(Sp),
            "lr" | "r14" => Some(Lr),
            "pc" | "r15" => Some(Pc),
            "xpsr" | "psr" => Some(Xpsr),
            "msp" => Some(Msp),
            "psp" => Some(Psp),
            "primask" => Some(Primask),
            "basepri" => Some(Basepri),
            "faultmask" => Some(Faultmask),
            "control" => Some(Control),
            "fpscr" => Some(Fpscr),
            _ => None,
        };
        if let Some(reg) = named {
            return Ok(reg);
        }
        let numbered = |prefix: &str, max: u8| {
            lower
                .strip_prefix(prefix)
                .and_then(|n| n.parse::<u8>().ok())
                .filter(|&n| n <= max)
        };
        if let Some(n) = numbered("r", 12) {
            return Ok(Self::GENERAL[usize::from(n)]);
        }
        if let Some(n) = numbered("s", 31) {
            return Ok(S(n));
        }
        Err(Error::InvalidArgument("unknown core register name"))
    }
}

/// Architecture of a Cortex-M core, from `CPUID`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Arch {
    /// ARMv6-M: Cortex-M0, M0+, M1.
    V6M,
    /// ARMv7-M: Cortex-M3.
    V7M,
    /// ARMv7E-M: Cortex-M4, M7.
    V7EM,
    /// ARMv8-M Baseline: Cortex-M23.
    V8MBase,
    /// ARMv8-M Mainline: Cortex-M33, M35P, M55, M85, M52.
    V8MMain,
}

impl Arch {
    /// Whether the core has the Main Extension (BASEPRI, FAULTMASK, configurable faults).
    pub fn has_main_extension(self) -> bool {
        matches!(self, Arch::V7M | Arch::V7EM | Arch::V8MMain)
    }

    /// Whether this is an ARMv8-M architecture.
    pub fn is_v8m(self) -> bool {
        matches!(self, Arch::V8MBase | Arch::V8MMain)
    }

    /// Short name, such as `armv7e-m`.
    pub fn as_str(self) -> &'static str {
        match self {
            Arch::V6M => "armv6-m",
            Arch::V7M => "armv7-m",
            Arch::V7EM => "armv7e-m",
            Arch::V8MBase => "armv8-m.base",
            Arch::V8MMain => "armv8-m.main",
        }
    }
}

/// A decoded `CPUID` register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CpuId(pub u32);

impl CpuId {
    /// Implementer code: 0x41 is Arm.
    pub fn implementer(self) -> u8 {
        (self.0 >> 24) as u8
    }

    /// Part number, such as 0xC24 for the Cortex-M4.
    pub fn part_number(self) -> u16 {
        ((self.0 >> 4) & 0xFFF) as u16
    }

    /// Variant (the `r` in `r0p1`).
    pub fn variant(self) -> u8 {
        ((self.0 >> 20) & 0xF) as u8
    }

    /// Revision (the `p` in `r0p1`).
    pub fn revision(self) -> u8 {
        (self.0 & 0xF) as u8
    }

    /// The core's name and architecture, when the part number is a known Arm core.
    pub fn core(self) -> Option<(&'static str, Arch)> {
        if self.implementer() != 0x41 {
            return None;
        }
        Some(match self.part_number() {
            0xC20 => ("Cortex-M0", Arch::V6M),
            0xC60 => ("Cortex-M0+", Arch::V6M),
            0xC21 => ("Cortex-M1", Arch::V6M),
            0xC23 => ("Cortex-M3", Arch::V7M),
            0xC24 => ("Cortex-M4", Arch::V7EM),
            0xC27 => ("Cortex-M7", Arch::V7EM),
            0xD20 => ("Cortex-M23", Arch::V8MBase),
            0xD21 => ("Cortex-M33", Arch::V8MMain),
            0xD22 => ("Cortex-M55", Arch::V8MMain),
            0xD23 => ("Cortex-M85", Arch::V8MMain),
            0xD24 => ("Cortex-M52", Arch::V8MMain),
            0xD31 => ("Cortex-M35P", Arch::V8MMain),
            _ => return None,
        })
    }

    /// The architecture: from the part number when known, otherwise from the
    /// `Architecture` field (0xC is ARMv6-M, 0xF is ARMv7-M or later).
    pub fn arch(self) -> Arch {
        match self.core() {
            Some((_, arch)) => arch,
            None if (self.0 >> 16) & 0xF == 0xC => Arch::V6M,
            None => Arch::V7M,
        }
    }

    /// The architecture of a core whose part number may be unknown, such as one from an
    /// implementer other than Arm (the Arm China Star-MC1 is ARMv8-M Mainline), given the
    /// value of [`dwt::DWT_DEVARCH`]. An ARMv8-M DWT identifies itself there; the
    /// `Architecture` field then tells Baseline (0xC, as for ARMv6-M) from Mainline (0xF).
    pub fn arch_given_dwt_devarch(self, devarch: u32) -> Arch {
        if self.core().is_some() || devarch & 0x1F_FFFF != dwt::DEVARCH_V8M {
            return self.arch();
        }
        if (self.0 >> 16) & 0xF == 0xC {
            Arch::V8MBase
        } else {
            Arch::V8MMain
        }
    }
}

/// Core state decoded from `DHCSR`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CoreStatus {
    /// The core is halted in debug state.
    pub halted: bool,
    /// The core is sleeping.
    pub sleeping: bool,
    /// The core is locked up after an unrecoverable exception.
    pub locked_up: bool,
    /// The core was reset since `DHCSR` was last read.
    pub reset_since_last_read: bool,
}

impl CoreStatus {
    /// Decodes a `DHCSR` value.
    pub fn from_dhcsr(dhcsr: u32) -> Self {
        Self {
            halted: dhcsr & DHCSR_S_HALT != 0,
            sleeping: dhcsr & DHCSR_S_SLEEP != 0,
            locked_up: dhcsr & DHCSR_S_LOCKUP != 0,
            reset_since_last_read: dhcsr & DHCSR_S_RESET_ST != 0,
        }
    }
}

/// Run control of one Cortex-M core.
#[derive(Debug)]
pub struct CortexM<M> {
    mem: M,
    timeout: Duration,
}

impl<M: MemoryAccess> CortexM<M> {
    /// Default limit for waiting on the core.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(500);

    /// Controls the core whose System Control Space `mem` reaches.
    pub fn new(mem: M) -> Self {
        Self {
            mem,
            timeout: Self::DEFAULT_TIMEOUT,
        }
    }

    /// Changes how long operations wait for the core.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Memory as the debugger sees it.
    pub fn memory(&mut self) -> &mut M {
        &mut self.mem
    }

    /// Returns the memory access.
    pub fn into_memory(self) -> M {
        self.mem
    }

    /// The `CPUID` register.
    pub fn cpuid(&mut self) -> Result<CpuId> {
        self.mem.read_u32(u64::from(regs::CPUID)).map(CpuId)
    }

    /// Whether the core has a floating-point unit.
    pub fn has_fpu(&mut self) -> Result<bool> {
        if self.cpuid()?.arch() == Arch::V6M {
            return Ok(false);
        }
        Ok(self.mem.read_u32(u64::from(regs::MVFR0))? != 0)
    }

    /// Reads `DHCSR` and decodes it. Reading clears the sticky `S_RESET_ST` flag.
    pub fn status(&mut self) -> Result<CoreStatus> {
        Ok(CoreStatus::from_dhcsr(self.dhcsr()?))
    }

    /// Enables halting debug without halting the core.
    pub fn enable_debug(&mut self) -> Result<()> {
        let control = self.dhcsr()? & (DHCSR_C_HALT | DHCSR_C_STEP | DHCSR_C_MASKINTS);
        self.write_dhcsr(DHCSR_C_DEBUGEN | control)
    }

    /// Halts the core and waits until it is halted.
    pub fn halt(&mut self) -> Result<()> {
        self.write_dhcsr(DHCSR_C_DEBUGEN | DHCSR_C_HALT)?;
        self.wait_for_halt()
    }

    /// Lets the core run.
    pub fn resume(&mut self) -> Result<()> {
        self.write_dhcsr(DHCSR_C_DEBUGEN)
    }

    /// Moves PC past a `BKPT` instruction in the firmware at `pc`, where the core is halted,
    /// and returns whether there is one. The core would otherwise run it again when let go,
    /// and halt again, or fault once halting debug is off.
    ///
    /// Semihosting calls (`BKPT 0xAB`) are not serviced: one is moved past with R0, its
    /// result, set to -1, which semihosting calls return when they fail. Left as it was,
    /// R0 would still hold the operation number, which the firmware would take for a
    /// result, such as a valid file handle from `SYS_OPEN`.
    pub fn skip_bkpt(&mut self, pc: u32) -> Result<bool> {
        let mut code = [0u8; 2];
        self.mem.read_bytes(u64::from(pc), &mut code)?;
        let instruction = u16::from_le_bytes(code);
        if !is_bkpt(instruction) {
            return Ok(false);
        }
        if instruction == SEMIHOSTING_BKPT {
            self.write_core_reg(CoreRegister::R0, u32::MAX)?;
        }
        self.write_core_reg(CoreRegister::Pc, pc.wrapping_add(2))?;
        Ok(true)
    }

    /// Turns halting debug off, so that the core behaves as with no debugger attached: a
    /// `BKPT` or a caught exception no longer halts it. A halted core is let run first,
    /// because clearing `C_DEBUGEN` is the only way out of debug state once the debugger
    /// is gone.
    pub fn disable_debug(&mut self) -> Result<()> {
        if self.dhcsr()? & DHCSR_S_HALT != 0 {
            self.write_dhcsr(DHCSR_C_DEBUGEN)?;
        }
        self.write_dhcsr(0)
    }

    /// Makes the core halt on its first instruction after the next reset: enables halting
    /// debug, requests a halt and sets `DEMCR.VC_CORERESET`. Both survive a system reset,
    /// so this works while the reset line is held. Returns `DEMCR` as it was, for
    /// [`disarm_reset_catch`](Self::disarm_reset_catch).
    pub fn arm_reset_catch(&mut self) -> Result<u32> {
        self.write_dhcsr(DHCSR_C_DEBUGEN | DHCSR_C_HALT)?;
        let address = u64::from(regs::DEMCR);
        let demcr = self.mem.read_u32(address)?;
        self.mem.write_u32(address, demcr | DEMCR_VC_CORERESET)?;
        Ok(demcr)
    }

    /// Puts `DEMCR.VC_CORERESET` back to its value in `demcr`, as returned by
    /// [`arm_reset_catch`](Self::arm_reset_catch).
    pub fn disarm_reset_catch(&mut self, demcr: u32) -> Result<()> {
        let address = u64::from(regs::DEMCR);
        let now = self.mem.read_u32(address)?;
        self.mem.write_u32(
            address,
            (now & !DEMCR_VC_CORERESET) | (demcr & DEMCR_VC_CORERESET),
        )
    }

    /// Executes one instruction on a halted core. Interrupts stay masked during the step,
    /// so a pending interrupt does not turn one step into a whole handler.
    pub fn step(&mut self) -> Result<()> {
        // C_MASKINTS may only change while the core is halted, so set it before stepping.
        self.write_dhcsr(DHCSR_C_DEBUGEN | DHCSR_C_HALT | DHCSR_C_MASKINTS)?;
        self.write_dhcsr(DHCSR_C_DEBUGEN | DHCSR_C_MASKINTS | DHCSR_C_STEP)?;
        self.wait_for_halt()?;
        self.write_dhcsr(DHCSR_C_DEBUGEN | DHCSR_C_HALT)
    }

    /// Waits until the core is halted, by a request, a breakpoint or a step.
    pub fn wait_for_halt(&mut self) -> Result<()> {
        self.wait("the core to halt", |dhcsr| dhcsr & DHCSR_S_HALT != 0)
            .map(drop)
    }

    /// Reads `DFSR`: why the core last entered debug state.
    pub fn dfsr(&mut self) -> Result<u32> {
        self.mem.read_u32(u64::from(regs::DFSR))
    }

    /// Clears every `DFSR` bit, so that the next halt reports only its own reason.
    pub fn clear_dfsr(&mut self) -> Result<()> {
        self.mem.write_u32(u64::from(regs::DFSR), dfsr::ALL)
    }

    /// The vector catch bits currently set in `DEMCR`.
    pub fn vector_catch(&mut self) -> Result<VectorCatch> {
        let demcr = self.mem.read_u32(u64::from(regs::DEMCR))?;
        Ok(VectorCatch(demcr & VectorCatch::MASK))
    }

    /// Replaces the vector catch bits in `DEMCR`, leaving its other bits alone.
    pub fn set_vector_catch(&mut self, catch: VectorCatch) -> Result<()> {
        let address = u64::from(regs::DEMCR);
        let demcr = self.mem.read_u32(address)?;
        self.mem.write_u32(
            address,
            (demcr & !VectorCatch::MASK) | (catch.0 & VectorCatch::MASK),
        )
    }

    /// Resets the whole system through `AIRCR.SYSRESETREQ` and halts the core on the first
    /// instruction.
    pub fn reset_and_halt(&mut self) -> Result<()> {
        self.write_dhcsr(DHCSR_C_DEBUGEN)?;
        let demcr_address = u64::from(regs::DEMCR);
        let demcr = self.mem.read_u32(demcr_address)?;
        self.mem
            .write_u32(demcr_address, demcr | DEMCR_VC_CORERESET)?;
        // Clear a stale S_RESET_ST so that the wait below sees this reset.
        self.dhcsr()?;
        self.request_system_reset()?;
        let mut reset_seen = false;
        self.wait_through_reset("the core to halt after reset", |dhcsr| {
            reset_seen |= dhcsr & DHCSR_S_RESET_ST != 0;
            reset_seen && dhcsr & DHCSR_S_HALT != 0
        })?;
        self.mem
            .write_u32(demcr_address, demcr & !DEMCR_VC_CORERESET)
    }

    /// Resets the whole system through `AIRCR.SYSRESETREQ` and lets it run.
    pub fn reset_and_run(&mut self) -> Result<()> {
        let demcr_address = u64::from(regs::DEMCR);
        let demcr = self.mem.read_u32(demcr_address)?;
        if demcr & DEMCR_VC_CORERESET != 0 {
            self.mem
                .write_u32(demcr_address, demcr & !DEMCR_VC_CORERESET)?;
        }
        self.dhcsr()?;
        // Clear C_HALT so that the core runs out of reset.
        self.write_dhcsr(DHCSR_C_DEBUGEN)?;
        self.request_system_reset()?;
        self.wait_through_reset("the core to come out of reset", |dhcsr| {
            dhcsr & DHCSR_S_RESET_ST != 0
        })
        .map(drop)
    }

    /// Writes `AIRCR.SYSRESETREQ`. The reset can begin before the write is acknowledged, so
    /// a lost acknowledge is expected and not an error.
    fn request_system_reset(&mut self) -> Result<()> {
        match self
            .mem
            .write_u32(u64::from(regs::AIRCR), AIRCR_VECTKEY | AIRCR_SYSRESETREQ)
        {
            Ok(()) | Err(Error::Ack { .. }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Reads a core register. The core must be halted.
    pub fn read_core_reg(&mut self, reg: CoreRegister) -> Result<u32> {
        let raw = self.read_selector(reg.selector())?;
        Ok(match reg.packed_shift() {
            Some(shift) => (raw >> shift) & 0xFF,
            None => raw,
        })
    }

    /// Writes a core register. The core must be halted.
    pub fn write_core_reg(&mut self, reg: CoreRegister, value: u32) -> Result<()> {
        let raw = match reg.packed_shift() {
            Some(shift) => {
                let current = self.read_selector(reg.selector())?;
                (current & !(0xFF << shift)) | ((value & 0xFF) << shift)
            }
            None => value,
        };
        self.mem.write_u32(u64::from(regs::DCRDR), raw)?;
        self.mem
            .write_u32(u64::from(regs::DCRSR), reg.selector() | DCRSR_REGWNR)?;
        self.wait("a core register transfer", |dhcsr| {
            dhcsr & DHCSR_S_REGRDY != 0
        })
        .map(drop)
    }

    fn read_selector(&mut self, selector: u32) -> Result<u32> {
        self.mem.write_u32(u64::from(regs::DCRSR), selector)?;
        self.wait("a core register transfer", |dhcsr| {
            dhcsr & DHCSR_S_REGRDY != 0
        })?;
        self.mem.read_u32(u64::from(regs::DCRDR))
    }

    fn dhcsr(&mut self) -> Result<u32> {
        self.mem.read_u32(u64::from(regs::DHCSR))
    }

    fn write_dhcsr(&mut self, control: u32) -> Result<()> {
        self.mem
            .write_u32(u64::from(regs::DHCSR), DHCSR_DBGKEY | control)
    }

    /// Polls `DHCSR` while the chip resets, until `done` accepts it, returning the
    /// accepted value. Many chips answer debug accesses with a fault, or not at all, for
    /// a moment while they come out of reset, so failed reads are retried (with the
    /// bus's sticky errors cleared) until the timeout, a millisecond apart. If the core
    /// never answers, the last error is returned.
    fn wait_through_reset(
        &mut self,
        what: &'static str,
        mut done: impl FnMut(u32) -> bool,
    ) -> Result<u32> {
        let start = Instant::now();
        loop {
            let last_error = match self.dhcsr() {
                Ok(dhcsr) if done(dhcsr) => return Ok(dhcsr),
                Ok(_) => None,
                Err(e @ Error::Ack { .. }) => {
                    let _ = self.mem.recover();
                    Some(e)
                }
                Err(e) => return Err(e),
            };
            if start.elapsed() >= self.timeout {
                return Err(last_error.unwrap_or(Error::Timeout(what)));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Polls `DHCSR` until `done` accepts it, returning the accepted value.
    fn wait(&mut self, what: &'static str, mut done: impl FnMut(u32) -> bool) -> Result<u32> {
        let start = Instant::now();
        loop {
            let dhcsr = self.dhcsr()?;
            if done(dhcsr) {
                return Ok(dhcsr);
            }
            if start.elapsed() >= self.timeout {
                return Err(Error::Timeout(what));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adi::{ApAddress, DebugPort, MemAp};
    use crate::sim::{SIM_CPUID, SimTarget};

    fn connected() -> DebugPort<SimTarget> {
        let mut dp = DebugPort::new(SimTarget::new());
        dp.connect_swd().unwrap();
        dp.power_up(Duration::from_millis(100)).unwrap();
        dp
    }

    #[test]
    fn halt_and_core_registers() {
        let mut dp = connected();
        let mut core = CortexM::new(MemAp::new(&mut dp, ApAddress::V1(0)));
        assert_eq!(core.cpuid().unwrap(), CpuId(SIM_CPUID));
        assert_eq!(
            core.cpuid().unwrap().core(),
            Some(("Cortex-M4", Arch::V7EM))
        );
        assert!(!core.status().unwrap().halted);
        core.halt().unwrap();
        assert!(core.status().unwrap().halted);
        for (i, reg) in CoreRegister::GENERAL.into_iter().enumerate() {
            core.write_core_reg(reg, 0x1000 + i as u32).unwrap();
        }
        core.write_core_reg(CoreRegister::Pc, 0x0800_0100).unwrap();
        assert_eq!(core.read_core_reg(CoreRegister::R7).unwrap(), 0x1007);
        assert_eq!(core.read_core_reg(CoreRegister::Pc).unwrap(), 0x0800_0100);
        core.step().unwrap();
        assert_eq!(core.read_core_reg(CoreRegister::Pc).unwrap(), 0x0800_0102);
    }

    #[test]
    fn packed_special_registers_are_read_and_written_by_byte() {
        let mut dp = connected();
        let mut core = CortexM::new(MemAp::new(&mut dp, ApAddress::V1(0)));
        core.halt().unwrap();
        core.write_core_reg(CoreRegister::Control, 0x2).unwrap();
        core.write_core_reg(CoreRegister::Primask, 0x1).unwrap();
        core.write_core_reg(CoreRegister::Basepri, 0x40).unwrap();
        assert_eq!(core.read_core_reg(CoreRegister::Control).unwrap(), 0x2);
        assert_eq!(core.read_core_reg(CoreRegister::Primask).unwrap(), 0x1);
        assert_eq!(core.read_core_reg(CoreRegister::Basepri).unwrap(), 0x40);
        assert_eq!(core.read_core_reg(CoreRegister::Faultmask).unwrap(), 0);
    }

    #[test]
    fn register_names_round_trip() {
        for reg in CoreRegister::all(Arch::V7EM, true) {
            assert_eq!(reg.name().parse::<CoreRegister>().unwrap(), reg);
        }
        assert_eq!("R13".parse::<CoreRegister>().unwrap(), CoreRegister::Sp);
        assert!("r16".parse::<CoreRegister>().is_err());
        assert!("s32".parse::<CoreRegister>().is_err());
        assert_eq!(CoreRegister::all(Arch::V6M, false).len(), 21);
        assert_eq!(CoreRegister::all(Arch::V7EM, true).len(), 23 + 33);
    }

    #[test]
    fn reset_and_halt_stops_at_the_reset_vector() {
        let mut dp = connected();
        dp.probe().poke(0x0000_0000, 0x2000_8000);
        dp.probe().poke(0x0000_0004, 0x0800_0201);
        {
            let mut core = CortexM::new(MemAp::new(&mut dp, ApAddress::V1(0)));
            core.reset_and_halt().unwrap();
            assert!(core.status().unwrap().halted);
            assert_eq!(core.read_core_reg(CoreRegister::Pc).unwrap(), 0x0800_0200);
            assert_eq!(core.read_core_reg(CoreRegister::Sp).unwrap(), 0x2000_8000);
            let demcr = core.memory().read_u32(u64::from(regs::DEMCR)).unwrap();
            assert_eq!(
                demcr & DEMCR_VC_CORERESET,
                0,
                "vector catch must be cleared again"
            );
        }
        assert_eq!(dp.probe().resets, 1);
    }

    #[test]
    fn resets_ride_out_faults_while_the_chip_comes_out_of_reset() {
        let mut dp = connected();
        dp.probe().poke(0x0000_0000, 0x2000_8000);
        dp.probe().poke(0x0000_0004, 0x0800_0201);
        dp.probe().faults_after_reset = 3;
        {
            let mut core = CortexM::new(MemAp::new(&mut dp, ApAddress::V1(0)));
            core.reset_and_halt().unwrap();
            assert_eq!(core.read_core_reg(CoreRegister::Pc).unwrap(), 0x0800_0200);
            core.reset_and_run().unwrap();
            assert!(!core.status().unwrap().halted);
        }
        assert_eq!(dp.probe().resets, 2);
    }

    #[test]
    fn a_core_that_never_answers_after_reset_reports_the_fault() {
        let mut dp = connected();
        dp.probe().faults_after_reset = u32::MAX;
        let mut core = CortexM::new(MemAp::new(&mut dp, ApAddress::V1(0)))
            .with_timeout(Duration::from_millis(20));
        let err = core.reset_and_halt().unwrap_err();
        assert!(
            matches!(
                err,
                Error::Ack {
                    ack: crate::proto::Ack::Fault,
                    ..
                }
            ),
            "{err:?}"
        );
    }

    #[test]
    fn reset_and_run_leaves_the_core_running() {
        let mut dp = connected();
        dp.probe().poke(0x0000_0004, 0x0800_0201);
        {
            let mut core = CortexM::new(MemAp::new(&mut dp, ApAddress::V1(0)));
            core.halt().unwrap();
            core.reset_and_run().unwrap();
            assert!(!core.status().unwrap().halted);
        }
        assert_eq!(dp.probe().resets, 1);
    }

    #[test]
    fn vector_catch_keeps_other_demcr_bits() {
        let mut dp = connected();
        let mut core = CortexM::new(MemAp::new(&mut dp, ApAddress::V1(0)));
        core.memory()
            .write_u32(u64::from(regs::DEMCR), DEMCR_TRCENA)
            .unwrap();
        core.set_vector_catch(VectorCatch::HARD_FAULT | VectorCatch::BUS_FAULT)
            .unwrap();
        let demcr = core.memory().read_u32(u64::from(regs::DEMCR)).unwrap();
        assert_eq!(demcr, DEMCR_TRCENA | (1 << 10) | (1 << 8));
        assert!(
            core.vector_catch()
                .unwrap()
                .contains(VectorCatch::HARD_FAULT)
        );
    }

    #[test]
    fn unknown_parts_are_placed_by_their_dwt() {
        // Arm China Star-MC1: implementer 0x63, part 0x132, Architecture 0xF.
        let star = CpuId(0x631F_1320);
        assert_eq!(star.core(), None);
        assert_eq!(star.arch(), Arch::V7M);
        assert_eq!(star.arch_given_dwt_devarch(0x4770_1A02), Arch::V8MMain);
        assert_eq!(star.arch_given_dwt_devarch(0), Arch::V7M);
        // An unknown Baseline part.
        let baseline = CpuId(0x630C_0010);
        assert_eq!(baseline.arch_given_dwt_devarch(0x4770_1A02), Arch::V8MBase);
        assert_eq!(baseline.arch_given_dwt_devarch(0), Arch::V6M);
        // A known part keeps its own architecture.
        assert_eq!(
            CpuId(SIM_CPUID).arch_given_dwt_devarch(0x4770_1A02),
            CpuId(SIM_CPUID).arch()
        );
    }
}
