//! Cortex-M run control and core-register access (ARMv6-M, ARMv7-M, ARMv8-M).

use std::time::{Duration, Instant};

use crate::memory::MemoryAccess;
use crate::{Error, Result};

/// Addresses of the System Control Space registers used for debug.
pub mod regs {
    /// CPU identification.
    pub const CPUID: u32 = 0xE000_ED00;
    /// Application interrupt and reset control.
    pub const AIRCR: u32 = 0xE000_ED0C;
    /// Debug halting control and status.
    pub const DHCSR: u32 = 0xE000_EDF0;
    /// Debug core register selector.
    pub const DCRSR: u32 = 0xE000_EDF4;
    /// Debug core register data.
    pub const DCRDR: u32 = 0xE000_EDF8;
    /// Debug exception and monitor control.
    pub const DEMCR: u32 = 0xE000_EDFC;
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
/// `AIRCR` write key.
pub const AIRCR_VECTKEY: u32 = 0x05FA << 16;
/// `AIRCR.SYSRESETREQ`: request a system reset.
pub const AIRCR_SYSRESETREQ: u32 = 1 << 2;

/// `xPSR.T`: Thumb state, which must always be set on Cortex-M.
pub const XPSR_THUMB: u32 = 1 << 24;

/// Core registers reachable through `DCRSR`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
    Msp,
    Psp,
}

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

    /// The `DCRSR.REGSEL` value for the register: the variants are declared in selector
    /// order, R0 = 0 through PSP = 18.
    pub fn selector(self) -> u32 {
        self as u32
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
    pub fn cpuid(&mut self) -> Result<u32> {
        self.mem.read_u32(u64::from(regs::CPUID))
    }

    /// Reads `DHCSR` and decodes it. Reading clears the sticky `S_RESET_ST` flag.
    pub fn status(&mut self) -> Result<CoreStatus> {
        Ok(CoreStatus::from_dhcsr(self.dhcsr()?))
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

    /// Executes one instruction on a halted core.
    pub fn step(&mut self) -> Result<()> {
        self.write_dhcsr(DHCSR_C_DEBUGEN | DHCSR_C_STEP)?;
        self.wait_for_halt()
    }

    /// Waits until the core is halted, by a request, a breakpoint or a step.
    pub fn wait_for_halt(&mut self) -> Result<()> {
        self.wait("the core to halt", |dhcsr| dhcsr & DHCSR_S_HALT != 0)
            .map(drop)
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
        // The reset can begin before the write is acknowledged; a lost acknowledge here
        // is expected and not an error.
        match self
            .mem
            .write_u32(u64::from(regs::AIRCR), AIRCR_VECTKEY | AIRCR_SYSRESETREQ)
        {
            Ok(()) | Err(Error::Ack { .. }) => {}
            Err(e) => return Err(e),
        }
        let mut reset_seen = false;
        self.wait("the core to halt after reset", |dhcsr| {
            reset_seen |= dhcsr & DHCSR_S_RESET_ST != 0;
            reset_seen && dhcsr & DHCSR_S_HALT != 0
        })?;
        self.mem
            .write_u32(demcr_address, demcr & !DEMCR_VC_CORERESET)
    }

    /// Reads a core register. The core must be halted.
    pub fn read_core_reg(&mut self, reg: CoreRegister) -> Result<u32> {
        self.mem.write_u32(u64::from(regs::DCRSR), reg.selector())?;
        self.wait("a core register transfer", |dhcsr| {
            dhcsr & DHCSR_S_REGRDY != 0
        })?;
        self.mem.read_u32(u64::from(regs::DCRDR))
    }

    /// Writes a core register. The core must be halted.
    pub fn write_core_reg(&mut self, reg: CoreRegister, value: u32) -> Result<()> {
        self.mem.write_u32(u64::from(regs::DCRDR), value)?;
        self.mem
            .write_u32(u64::from(regs::DCRSR), reg.selector() | DCRSR_REGWNR)?;
        self.wait("a core register transfer", |dhcsr| {
            dhcsr & DHCSR_S_REGRDY != 0
        })
        .map(drop)
    }

    fn dhcsr(&mut self) -> Result<u32> {
        self.mem.read_u32(u64::from(regs::DHCSR))
    }

    fn write_dhcsr(&mut self, control: u32) -> Result<()> {
        self.mem
            .write_u32(u64::from(regs::DHCSR), DHCSR_DBGKEY | control)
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
        assert_eq!(core.cpuid().unwrap(), SIM_CPUID);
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
}
