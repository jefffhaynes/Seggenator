//! RISC-V external debug, as the RISC-V Debug Specification (versions 0.13 and 1.0)
//! defines it.
//!
//! A debugger reaches a RISC-V chip's harts through its Debug Module, whose registers it
//! reads and writes over a [`Dmi`](dmi::Dmi): a JTAG Debug Transport Module
//! ([`JtagDtm`](dmi::JtagDtm)) on most chips, or memory behind an Arm access port
//! ([`MemoryDmi`](dmi::MemoryDmi)) on chips such as the RP2350.
//!
//! [`DebugModule`] does the rest:
//!
//! - Run control of each hart: halt, resume, single-step, reset (with or without halting
//!   at the reset vector) and why the hart halted.
//! - Registers: the general-purpose and floating-point registers and the CSRs, by abstract
//!   command, falling back to the program buffer for CSRs where the hart only gives
//!   abstract access to GPRs (as Hazard3 does).
//! - Memory, as [`MemoryAccess`]: through System Bus Access where the module has it, which
//!   works while harts run, and otherwise through load and store instructions in the
//!   program buffer of a halted hart.
//! - Hardware triggers (`mcontrol` and `mcontrol6`) on an address or an aligned
//!   power-of-two range, as breakpoints and watchpoints, and making `ebreak` halt the
//!   hart, for software breakpoints.

pub mod dmi;
pub mod regs;
#[cfg(test)]
mod tests;

use std::fmt;
use std::time::{Duration, Instant};

use dmi::{Dmi, DmiOp};
use regs::{abstractcs, command, csr, dcsr, dm, dmcontrol, dmstatus, inst, sbcs, trigger};

use crate::{Error, MemoryAccess, Result};

/// A register of a RISC-V hart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Register {
    /// General-purpose register `x0` to `x31`.
    Gpr(u8),
    /// Floating-point register `f0` to `f31`.
    Fpr(u8),
    /// A control and status register, by number.
    Csr(u16),
    /// The program counter: where a halted hart resumes (the `dpc` CSR).
    Pc,
}

/// ABI names of `x0` to `x31`.
const GPR_NAMES: [&str; 32] = [
    "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4",
    "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
    "t5", "t6",
];

/// Names of the CSRs a debugger commonly looks at.
const CSR_NAMES: [(u16, &str); 22] = [
    (0x300, "mstatus"),
    (0x301, "misa"),
    (0x304, "mie"),
    (0x305, "mtvec"),
    (0x340, "mscratch"),
    (0x341, "mepc"),
    (0x342, "mcause"),
    (0x343, "mtval"),
    (0x344, "mip"),
    (0x7A0, "tselect"),
    (0x7A1, "tdata1"),
    (0x7A2, "tdata2"),
    (0x7A3, "tdata3"),
    (0x7A4, "tinfo"),
    (0x7B0, "dcsr"),
    (0x7B1, "dpc"),
    (0x7B2, "dscratch0"),
    (0x7B3, "dscratch1"),
    (0xF11, "mvendorid"),
    (0xF12, "marchid"),
    (0xF13, "mimpid"),
    (0xF14, "mhartid"),
];

impl Register {
    /// `x0` to `x31`, then the PC: what a debugger shows as a hart's core registers.
    pub fn core() -> Vec<Register> {
        (0..32).map(Register::Gpr).chain([Register::Pc]).collect()
    }

    /// The register's number in abstract commands (`regno`). The PC has none; it is
    /// reached as `dpc`.
    pub fn regno(self) -> u16 {
        match self {
            Register::Gpr(n) => 0x1000 + u16::from(n & 0x1F),
            Register::Fpr(n) => 0x1020 + u16::from(n & 0x1F),
            Register::Csr(number) => number & 0xFFF,
            Register::Pc => csr::DPC,
        }
    }

    /// The name a debugger shows: the ABI name of a GPR (`sp`, `a0`), `f0` to `f31`, a
    /// CSR's name where it is a common one or `csr` and its number otherwise, and `pc`.
    pub fn name(self) -> String {
        match self {
            Register::Gpr(n) => GPR_NAMES[usize::from(n & 0x1F)].to_string(),
            Register::Fpr(n) => format!("f{}", n & 0x1F),
            Register::Csr(number) => CSR_NAMES
                .iter()
                .find(|(n, _)| *n == number)
                .map_or_else(|| format!("csr{number:#05x}"), |(_, name)| name.to_string()),
            Register::Pc => "pc".to_string(),
        }
    }

    /// Parses a register name: `x0` to `x31` or their ABI names (`fp` for `s0` too),
    /// `f0` to `f31`, `pc`, a CSR's common name, or `csr` and a number such as `csr0x7b0`.
    pub fn from_name(name: &str) -> Option<Register> {
        let name = name.trim().to_ascii_lowercase();
        if name == "pc" {
            return Some(Register::Pc);
        }
        if name == "fp" {
            return Some(Register::Gpr(8));
        }
        if let Some(n) = GPR_NAMES.iter().position(|g| *g == name) {
            return Some(Register::Gpr(n as u8));
        }
        let index = |digits: &str| digits.parse::<u8>().ok().filter(|n| *n < 32);
        if let Some(n) = name.strip_prefix('x').and_then(index) {
            return Some(Register::Gpr(n));
        }
        if let Some(n) = name.strip_prefix('f').and_then(index) {
            return Some(Register::Fpr(n));
        }
        if let Some((number, _)) = CSR_NAMES.iter().find(|(_, n)| *n == name) {
            return Some(Register::Csr(*number));
        }
        let number = name.strip_prefix("csr")?;
        let number = match number.strip_prefix("0x") {
            Some(hex) => u16::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        (number <= 0xFFF).then_some(Register::Csr(number))
    }
}

impl fmt::Display for Register {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

/// Why a hart entered debug mode, from `dcsr.cause`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HaltCause {
    /// It executed `ebreak` with the `dcsr` bit for its privilege mode set.
    Ebreak,
    /// A trigger fired.
    Trigger,
    /// The debugger asked it to halt.
    HaltRequest,
    /// It finished a single step.
    Step,
    /// It halted coming out of reset, as the debugger asked.
    ResetHaltRequest,
    /// Another hart in its halt group halted.
    Group,
    /// Any other cause value.
    Other(u8),
}

impl HaltCause {
    /// Decodes `dcsr.cause`.
    pub fn from_cause(cause: u8) -> Self {
        match cause {
            1 => HaltCause::Ebreak,
            2 => HaltCause::Trigger,
            3 => HaltCause::HaltRequest,
            4 => HaltCause::Step,
            5 => HaltCause::ResetHaltRequest,
            6 => HaltCause::Group,
            other => HaltCause::Other(other),
        }
    }
}

/// The selected hart's state, from `dmstatus`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct HartStatus {
    /// It is halted in debug mode.
    pub halted: bool,
    /// It is running.
    pub running: bool,
    /// It is unavailable: powered down, held in reset or otherwise out of reach for now.
    pub unavailable: bool,
    /// It has been reset since the debugger last acknowledged a reset.
    pub have_reset: bool,
}

impl HartStatus {
    /// Decodes a `dmstatus` value with one hart selected.
    pub fn from_dmstatus(value: u32) -> Self {
        Self {
            halted: value & dmstatus::ALLHALTED != 0,
            running: value & dmstatus::ALLRUNNING != 0,
            unavailable: value & dmstatus::ALLUNAVAIL != 0,
            have_reset: value & dmstatus::ALLHAVERESET != 0,
        }
    }
}

/// What a trigger matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TriggerKind {
    /// Fetching an instruction in the range: a hardware breakpoint.
    Execute,
    /// Loads from the range.
    Load,
    /// Stores to the range.
    Store,
    /// Loads from or stores to the range.
    Access,
}

impl TriggerKind {
    fn bits(self) -> u64 {
        match self {
            TriggerKind::Execute => trigger::EXECUTE,
            TriggerKind::Load => trigger::LOAD,
            TriggerKind::Store => trigger::STORE,
            TriggerKind::Access => trigger::LOAD | trigger::STORE,
        }
    }

    fn from_bits(bits: u64) -> Option<Self> {
        match bits & (trigger::EXECUTE | trigger::LOAD | trigger::STORE) {
            trigger::EXECUTE => Some(TriggerKind::Execute),
            trigger::LOAD => Some(TriggerKind::Load),
            trigger::STORE => Some(TriggerKind::Store),
            b if b == trigger::LOAD | trigger::STORE => Some(TriggerKind::Access),
            _ => None,
        }
    }
}

/// An address trigger that halts the hart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Trigger {
    /// What it matches.
    pub kind: TriggerKind,
    /// First address of the range.
    pub address: u64,
    /// Length of the range in bytes: 1, or a power of two that `address` is aligned to.
    /// A range longer than 1 byte uses the trigger's naturally-aligned power-of-two
    /// match, which not every hart has.
    pub len: u64,
}

impl Trigger {
    /// The `match` field and `tdata2` value that make a trigger cover the range.
    fn encode(&self) -> Result<(u64, u64)> {
        if self.len == 1 {
            return Ok((0, self.address));
        }
        if !self.len.is_power_of_two() || !self.address.is_multiple_of(self.len) {
            return Err(Error::InvalidArgument(
                "a trigger range is 1 byte or a power of two that its address is aligned to",
            ));
        }
        Ok((1, self.address | ((self.len >> 1) - 1)))
    }

    /// Decodes the `match` field and `tdata2` of a trigger set to halt on `kind`.
    fn decode(kind: TriggerKind, match_field: u64, tdata2: u64) -> Option<Self> {
        match match_field {
            0 => Some(Self {
                kind,
                address: tdata2,
                len: 1,
            }),
            1 => {
                let len = 2u64.checked_pow(tdata2.trailing_ones() + 1)?;
                Some(Self {
                    kind,
                    address: tdata2 & !(len - 1),
                    len,
                })
            }
            _ => None,
        }
    }
}

/// A failed abstract command, from `abstractcs.cmderr`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandError {
    /// A register of the running command was touched before it finished.
    Busy,
    /// The Debug Module or the hart does not support the command.
    NotSupported,
    /// The hart took an exception running the command, or the program buffer.
    Exception,
    /// The hart was not in the state the command needs: usually not halted.
    HaltResume,
    /// A bus error.
    Bus,
    /// Any other `cmderr` value.
    Other(u8),
}

impl CommandError {
    fn from_cmderr(value: u8) -> Self {
        match value {
            1 => CommandError::Busy,
            2 => CommandError::NotSupported,
            3 => CommandError::Exception,
            4 => CommandError::HaltResume,
            5 => CommandError::Bus,
            other => CommandError::Other(other),
        }
    }
}

impl From<CommandError> for Error {
    fn from(e: CommandError) -> Self {
        match e {
            CommandError::NotSupported => Error::Unsupported("that abstract command on this hart"),
            CommandError::Busy => {
                Error::Target("the Debug Module was still busy with an abstract command".into())
            }
            CommandError::Exception => {
                Error::Target("the hart took an exception running a debug command".into())
            }
            CommandError::HaltResume => Error::Target("the hart must be halted for that".into()),
            CommandError::Bus => Error::Target("a debug command hit a bus error".into()),
            CommandError::Other(code) => {
                Error::Target(format!("a debug command failed with cmderr {code}"))
            }
        }
    }
}

/// The scratch registers program-buffer code uses, saved and restored around it.
const S0: u8 = 8;
const S1: u8 = 9;

/// Most harts [`DebugModule::attach`] looks for.
pub const MAX_HARTS: u32 = 1024;

/// Most system bus accesses put in one DMI batch.
const SBA_CHUNK: usize = 32;

/// Most reads of `sbcs` put after each system bus access to give it time to finish. A bus
/// that needs longer gets its accesses one at a time.
const MAX_SBA_WAIT: usize = 16;

/// What the debugger learned about one hart.
#[derive(Clone, Copy, Debug, Default)]
struct HartCache {
    xlen: Option<u8>,
    abstract_csr: Option<bool>,
    triggers: Option<usize>,
    /// The debugger wrote memory since the hart last ran `fence.i`, so its instruction
    /// cache may hold code that memory no longer does.
    stale_code: bool,
}

/// A RISC-V Debug Module and the harts behind it. See the [module docs](self).
///
/// Operations apply to the selected hart, hart 0 until [`select_hart`](Self::select_hart)
/// picks another. Register, program buffer and trigger operations need it halted;
/// memory access through System Bus Access does not.
#[derive(Debug)]
pub struct DebugModule<D> {
    dmi: D,
    version: u8,
    hart: u32,
    harts: Vec<HartCache>,
    progbuf_size: usize,
    impebreak: bool,
    datacount: usize,
    reset_halt_req: bool,
    sbcs: u32,
    /// Reads of `sbcs` after each system bus access, which take the time the bus needs to
    /// finish it. It grows when the bus turns out to be slower.
    sba_wait: usize,
    progbuf: Vec<Option<u32>>,
    /// An abstract command has taken longer than the DMI operation after it, so results
    /// are read only once a command is known to have finished.
    slow_commands: bool,
    timeout: Duration,
}

impl<D: Dmi> DebugModule<D> {
    /// Default limit for waiting on a hart.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(500);

    /// Activates the Debug Module behind `dmi`, checks its version and authentication,
    /// counts its harts and reads what it supports. Harts keep running.
    pub fn attach(mut dmi: D) -> Result<Self> {
        let (status, _) = Self::activate(&mut dmi)?;
        match dmstatus::version(status) {
            2 | 3 => {}
            0 => return Err(Error::NoTarget("no RISC-V Debug Module answered")),
            1 => {
                return Err(Error::Unsupported(
                    "RISC-V debug spec 0.11 Debug Modules (only 0.13 and 1.0 are supported)",
                ));
            }
            _ => {
                return Err(Error::Target(format!(
                    "the Debug Module reports unknown version {}",
                    dmstatus::version(status)
                )));
            }
        }
        if status & dmstatus::AUTHENTICATED == 0 {
            return Err(Error::Unsupported(
                "Debug Modules that require authentication",
            ));
        }
        // hartsel is WARL: written with all ones, it reads back as the highest hart index
        // the module can select.
        dmi.write(
            dm::DMCONTROL,
            dmcontrol::DMACTIVE | dmcontrol::hartsel(0xF_FFFF),
        )?;
        let highest = dmcontrol::hartsel_of(dmi.read(dm::DMCONTROL)?).min(MAX_HARTS - 1);
        let mut count = 0;
        while count <= highest {
            dmi.write(
                dm::DMCONTROL,
                dmcontrol::DMACTIVE | dmcontrol::hartsel(count),
            )?;
            if dmi.read(dm::DMSTATUS)? & dmstatus::ANYNONEXISTENT != 0 {
                break;
            }
            count += 1;
        }
        if count == 0 {
            return Err(Error::NoTarget("the RISC-V Debug Module has no harts"));
        }
        dmi.write(dm::DMCONTROL, dmcontrol::DMACTIVE | dmcontrol::hartsel(0))?;
        let abstract_cs = dmi.read(dm::ABSTRACTCS)?;
        let sbcs = dmi.read(dm::SBCS)?;
        let has_sba = sbcs::version(sbcs) == 1 && sbcs::asize(sbcs) > 0;
        let progbuf_size = abstractcs::progbufsize(abstract_cs);
        Ok(Self {
            dmi,
            version: dmstatus::version(status),
            hart: 0,
            harts: vec![HartCache::default(); count as usize],
            progbuf_size,
            impebreak: status & dmstatus::IMPEBREAK != 0,
            datacount: abstractcs::datacount(abstract_cs),
            reset_halt_req: status & dmstatus::HASRESETHALTREQ != 0,
            sbcs: if has_sba { sbcs } else { 0 },
            sba_wait: 0,
            progbuf: vec![None; progbuf_size],
            slow_commands: false,
            timeout: Self::DEFAULT_TIMEOUT,
        })
    }

    /// Activates the module behind `dmi` if it is not active. Returns `dmstatus`, and
    /// whether the module was active already.
    fn activate(dmi: &mut D) -> Result<(u32, bool)> {
        let start = Instant::now();
        let was_active = dmi.read(dm::DMCONTROL)? & dmcontrol::DMACTIVE != 0;
        if !was_active {
            dmi.write(dm::DMCONTROL, dmcontrol::DMACTIVE)?;
            while dmi.read(dm::DMCONTROL)? & dmcontrol::DMACTIVE == 0 {
                if start.elapsed() > Self::DEFAULT_TIMEOUT {
                    return Err(Error::Timeout("the RISC-V Debug Module to become active"));
                }
            }
        }
        Ok((dmi.read(dm::DMSTATUS)?, was_active))
    }

    /// Connects again to a target that stopped answering: sets up the transport, activates
    /// the module and selects the same hart. Returns whether the module kept its state; it
    /// loses that with its power, and the harts then have lost their triggers and `dcsr`
    /// too, which the caller must set again.
    pub fn reconnect(&mut self) -> Result<bool> {
        self.dmi.reconnect()?;
        let (status, was_active) = Self::activate(&mut self.dmi)?;
        self.check_version(status)?;
        self.progbuf.fill(None);
        self.dmi.write(dm::DMCONTROL, self.control(0))?;
        // A command cut short may have left its error behind.
        self.dmi.write(dm::ABSTRACTCS, abstractcs::CMDERR)?;
        Ok(was_active)
    }

    /// Fails if `dmstatus` does not name the debug spec version the module had when the
    /// debugger attached. A line that is stuck low reads as version 0: no module.
    fn check_version(&self, status: u32) -> Result<()> {
        if dmstatus::version(status) == self.version {
            Ok(())
        } else {
            Err(Error::NoTarget("the RISC-V Debug Module stopped answering"))
        }
    }

    /// Changes how long operations wait for a hart.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The transport to the Debug Module.
    pub fn dmi(&mut self) -> &mut D {
        &mut self.dmi
    }

    /// Gives back the transport.
    pub fn into_dmi(self) -> D {
        self.dmi
    }

    /// The debug spec version the module implements: `"0.13"` or `"1.0"`.
    pub fn spec_version(&self) -> &'static str {
        if self.version == 3 { "1.0" } else { "0.13" }
    }

    /// Number of harts behind the module.
    pub fn hart_count(&self) -> u32 {
        self.harts.len() as u32
    }

    /// The hart operations apply to.
    pub fn selected_hart(&self) -> u32 {
        self.hart
    }

    /// Words in the program buffer.
    pub fn progbuf_size(&self) -> usize {
        self.progbuf_size
    }

    /// Whether the module has System Bus Access, which reaches memory while harts run.
    pub fn has_system_bus(&self) -> bool {
        self.sbcs != 0
    }

    /// Makes operations apply to hart `index`.
    pub fn select_hart(&mut self, index: u32) -> Result<()> {
        if index >= self.hart_count() {
            return Err(Error::InvalidArgument("no hart with that index"));
        }
        self.hart = index;
        self.dmi.write(dm::DMCONTROL, self.control(0))
    }

    /// A `dmcontrol` value that keeps the module active and the hart selected.
    fn control(&self, bits: u32) -> u32 {
        dmcontrol::DMACTIVE | dmcontrol::hartsel(self.hart) | bits
    }

    fn cache(&mut self) -> &mut HartCache {
        &mut self.harts[self.hart as usize]
    }

    /// The selected hart's state.
    pub fn status(&mut self) -> Result<HartStatus> {
        let status = self.dmi.read(dm::DMSTATUS)?;
        self.check_version(status)?;
        Ok(HartStatus::from_dmstatus(status))
    }

    /// Halts the selected hart and waits until it is halted.
    pub fn halt(&mut self) -> Result<()> {
        self.dmi
            .write(dm::DMCONTROL, self.control(dmcontrol::HALTREQ))?;
        let waited = self.wait("the hart to halt", |s| s & dmstatus::ALLHALTED != 0);
        self.dmi.write(dm::DMCONTROL, self.control(0))?;
        waited.map(drop)
    }

    /// Waits until the selected hart is halted, by a request, a trigger, `ebreak` or a
    /// step.
    pub fn wait_for_halt(&mut self) -> Result<()> {
        self.wait("the hart to halt", |s| s & dmstatus::ALLHALTED != 0)
            .map(drop)
    }

    /// Lets the selected hart run. Does nothing if it is running already.
    pub fn resume(&mut self) -> Result<()> {
        if !self.status()?.halted {
            return Ok(());
        }
        self.drop_stale_code()?;
        let dcsr_value = self.read_csr(csr::DCSR)?;
        if dcsr_value & dcsr::STEP != 0 {
            self.write_csr(csr::DCSR, dcsr_value & !dcsr::STEP)?;
        }
        self.request_resume()
    }

    /// Executes one instruction on the selected hart, which must be halted, and waits
    /// for it to halt again. Interrupts stay disabled during the step unless `dcsr.stepie`
    /// was set.
    pub fn step(&mut self) -> Result<()> {
        if !self.status()?.halted {
            return Err(Error::Target("the hart must be halted to step".into()));
        }
        self.drop_stale_code()?;
        let dcsr_value = self.read_csr(csr::DCSR)?;
        self.write_csr(csr::DCSR, dcsr_value | dcsr::STEP)?;
        let stepped = self.request_resume().and_then(|()| self.wait_for_halt());
        let restored = self.write_csr(csr::DCSR, dcsr_value & !dcsr::STEP);
        stepped.and(restored)
    }

    /// Has the selected hart, which must be halted, fetch code from memory again if the
    /// debugger has written memory since it last did: `fence` for the writes to be seen,
    /// then `fence.i` for the instruction cache. A hart without `fence.i` raises an
    /// exception, which stays in debug mode and changes nothing. One without a program
    /// buffer to run them from is let go as it is.
    fn drop_stale_code(&mut self) -> Result<()> {
        if !self.cache().stale_code {
            return Ok(());
        }
        if self.can_use_program() {
            for instruction in [inst::FENCE, inst::FENCE_I] {
                self.load_program(&[instruction])?;
                let command = command::access_register(0, command::POSTEXEC);
                let _ = self.execute(&[], command, &[])?;
            }
        }
        self.cache().stale_code = false;
        Ok(())
    }

    fn request_resume(&mut self) -> Result<()> {
        self.dmi
            .write(dm::DMCONTROL, self.control(dmcontrol::RESUMEREQ))?;
        let waited = self.wait("the hart to resume", |s| s & dmstatus::ALLRESUMEACK != 0);
        self.dmi.write(dm::DMCONTROL, self.control(0))?;
        waited.map(drop)
    }

    /// Why the selected hart last halted. It must be halted.
    pub fn halt_cause(&mut self) -> Result<HaltCause> {
        Ok(HaltCause::from_cause(dcsr::cause(
            self.read_csr(csr::DCSR)?,
        )))
    }

    /// Makes `ebreak` instructions halt the selected hart in every privilege mode, for
    /// software breakpoints, or leaves them to raise breakpoint exceptions as without a
    /// debugger. The hart must be halted.
    pub fn set_ebreak_halts(&mut self, halts: bool) -> Result<()> {
        let bits = dcsr::EBREAKM | dcsr::EBREAKS | dcsr::EBREAKU;
        let value = self.read_csr(csr::DCSR)?;
        let new = if halts { value | bits } else { value & !bits };
        if new != value {
            self.write_csr(csr::DCSR, new)?;
        }
        Ok(())
    }

    /// Moves PC past an `ebreak` in the firmware at `pc`, where the selected hart is halted,
    /// and returns whether there is one. The hart would otherwise run it again when let go,
    /// and halt again, or raise an exception once `ebreak` no longer halts it.
    ///
    /// Semihosting calls are not serviced: one is moved past with `a0`, its result, set to
    /// -1, as semihosting calls return when they fail. Code that can't be read counts as
    /// no `ebreak`.
    pub fn skip_ebreak(&mut self, pc: u64) -> Result<bool> {
        if self.code_at::<2>(pc)?.map(u16::from_le_bytes) == Some(inst::C_EBREAK) {
            self.write_register(Register::Pc, pc.wrapping_add(2))?;
            return Ok(true);
        }
        let word = |this: &mut Self, at| Ok::<_, Error>(this.code_at(at)?.map(u32::from_le_bytes));
        if word(self, pc)? != Some(inst::EBREAK) {
            return Ok(false);
        }
        if word(self, pc.wrapping_sub(4))? == Some(inst::SEMIHOSTING_ENTRY)
            && word(self, pc.wrapping_add(4))? == Some(inst::SEMIHOSTING_EXIT)
        {
            self.write_register(Register::Gpr(10), u64::MAX)?;
        }
        self.write_register(Register::Pc, pc.wrapping_add(4))?;
        Ok(true)
    }

    /// `N` bytes of code at `address`, or `None` where memory can't be read.
    fn code_at<const N: usize>(&mut self, address: u64) -> Result<Option<[u8; N]>> {
        let mut code = [0; N];
        match self.read_bytes(address, &mut code) {
            Ok(()) => Ok(Some(code)),
            Err(
                Error::MemoryFault { .. } | Error::AddressOutOfRange(_) | Error::Unsupported(_),
            ) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Resets the system, everything but the Debug Module, with `dmcontrol.ndmreset`. With
    /// `halt`, the selected hart halts before its first instruction (every hart, where the
    /// module supports halting on reset); otherwise it runs.
    pub fn reset(&mut self, halt: bool) -> Result<()> {
        let selected = self.hart;
        let use_reset_halt = halt && self.reset_halt_req;
        if use_reset_halt {
            for index in 0..self.hart_count() {
                self.hart = index;
                self.dmi
                    .write(dm::DMCONTROL, self.control(dmcontrol::SETRESETHALTREQ))?;
            }
            self.hart = selected;
        }
        // Without halt-on-reset support, a halt request held through the reset halts the
        // hart as soon as it can.
        let hold = if halt && !use_reset_halt {
            dmcontrol::HALTREQ
        } else {
            0
        };
        self.dmi
            .write(dm::DMCONTROL, self.control(dmcontrol::NDMRESET | hold))?;
        self.dmi.write(dm::DMCONTROL, self.control(hold))?;
        let waited = self
            .wait_through_reset("the hart to come out of reset", |s| {
                s & dmstatus::ALLHAVERESET != 0 && s & dmstatus::ALLUNAVAIL == 0
            })
            .and_then(|_| {
                if halt {
                    self.wait("the hart to halt after reset", |s| {
                        s & dmstatus::ALLHALTED != 0
                    })
                    .map(drop)
                } else {
                    Ok(())
                }
            });
        if use_reset_halt {
            for index in 0..self.hart_count() {
                self.hart = index;
                self.dmi
                    .write(dm::DMCONTROL, self.control(dmcontrol::CLRRESETHALTREQ))?;
            }
            self.hart = selected;
        }
        self.dmi
            .write(dm::DMCONTROL, self.control(dmcontrol::ACKHAVERESET))?;
        self.dmi.write(dm::DMCONTROL, self.control(0))?;
        for cache in &mut self.harts {
            cache.triggers = None;
        }
        waited
    }

    /// Clears the selected hart's `havereset` flag, so that the next reset shows in
    /// [`HartStatus::have_reset`] again.
    pub fn acknowledge_reset(&mut self) -> Result<()> {
        self.dmi
            .write(dm::DMCONTROL, self.control(dmcontrol::ACKHAVERESET))?;
        self.dmi.write(dm::DMCONTROL, self.control(0))
    }

    /// Polls `dmstatus` until `done` accepts it, returning the accepted value.
    fn wait(&mut self, what: &'static str, mut done: impl FnMut(u32) -> bool) -> Result<u32> {
        let start = Instant::now();
        loop {
            let status = self.dmi.read(dm::DMSTATUS)?;
            if done(status) {
                return Ok(status);
            }
            if start.elapsed() >= self.timeout {
                return Err(Error::Timeout(what));
            }
        }
    }

    /// Like [`wait`](Self::wait), but retries reads that fail while the chip resets, a
    /// millisecond apart.
    fn wait_through_reset(
        &mut self,
        what: &'static str,
        mut done: impl FnMut(u32) -> bool,
    ) -> Result<u32> {
        let start = Instant::now();
        loop {
            let last_error = match self.dmi.read(dm::DMSTATUS) {
                Ok(status) if done(status) => return Ok(status),
                Ok(_) => None,
                Err(e @ (Error::Target(_) | Error::Timeout(_))) => Some(e),
                Err(e) => return Err(e),
            };
            if start.elapsed() >= self.timeout {
                return Err(last_error.unwrap_or(Error::Timeout(what)));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    // ----- Abstract commands and the program buffer -----

    /// Writes `before`, starts `command` and, once it has finished, reads the registers
    /// in `after`. A failed command clears `cmderr` and comes back as the inner error.
    ///
    /// Registers in `after` are read in the same round trip as the command until a command
    /// turns out to take longer than that. Reading `data` too early sets `cmderr` to busy,
    /// which hides how the command itself went, so such a command is carried out again,
    /// and later ones are waited for before `after` is read. A command with an `after`
    /// must therefore be harmless to repeat, as reading a register is.
    fn execute(
        &mut self,
        before: &[DmiOp],
        command: u32,
        after: &[u32],
    ) -> Result<std::result::Result<Vec<u32>, CommandError>> {
        let mut start = before.to_vec();
        start.push(DmiOp::Write(dm::COMMAND, command));
        start.push(DmiOp::Read(dm::ABSTRACTCS));
        let reads: Vec<DmiOp> = after.iter().map(|&a| DmiOp::Read(a)).collect();

        if !after.is_empty() && !self.slow_commands {
            let ops: Vec<DmiOp> = start.iter().chain(&reads).copied().collect();
            let mut values = self.dmi.run(&ops)?;
            let after_values = values.split_off(values.len() - after.len());
            let cs = values.last().copied().unwrap_or(0);
            if cs & abstractcs::BUSY == 0 {
                return self.command_outcome(cs).map(|r| r.map(|()| after_values));
            }
            self.wait_for_command(cs)?;
            self.dmi.write(dm::ABSTRACTCS, abstractcs::CMDERR)?;
            self.slow_commands = true;
        }

        let cs = self.dmi.run(&start)?.last().copied().unwrap_or(0);
        let cs = self.wait_for_command(cs)?;
        match self.command_outcome(cs)? {
            Ok(()) if after.is_empty() => Ok(Ok(Vec::new())),
            Ok(()) => self.dmi.run(&reads).map(Ok),
            Err(e) => Ok(Err(e)),
        }
    }

    /// Waits for the running abstract command to finish, given the latest `abstractcs`,
    /// and returns the `abstractcs` that says it has.
    fn wait_for_command(&mut self, mut cs: u32) -> Result<u32> {
        let start = Instant::now();
        while cs & abstractcs::BUSY != 0 {
            if start.elapsed() >= self.timeout {
                return Err(Error::Timeout("a RISC-V abstract command"));
            }
            cs = self.dmi.read(dm::ABSTRACTCS)?;
        }
        Ok(cs)
    }

    /// How the command that left `abstractcs` at `cs` went, clearing its error.
    fn command_outcome(&mut self, cs: u32) -> Result<std::result::Result<(), CommandError>> {
        match abstractcs::cmderr(cs) {
            0 => Ok(Ok(())),
            code => {
                self.dmi.write(dm::ABSTRACTCS, abstractcs::CMDERR)?;
                Ok(Err(CommandError::from_cmderr(code)))
            }
        }
    }

    /// Reads (`write` None) or writes a register by abstract command, `size` bits wide,
    /// optionally running the program buffer afterwards.
    fn access_register(
        &mut self,
        regno: u16,
        size: u8,
        write: Option<u64>,
        postexec: bool,
    ) -> Result<std::result::Result<u64, CommandError>> {
        let mut flags = command::size(size) | command::TRANSFER;
        if postexec {
            flags |= command::POSTEXEC;
        }
        let mut before = Vec::new();
        let mut after = Vec::new();
        match write {
            Some(value) => {
                flags |= command::WRITE;
                before.push(DmiOp::Write(dm::DATA0, value as u32));
                if size == 64 {
                    before.push(DmiOp::Write(dm::DATA0 + 1, (value >> 32) as u32));
                }
            }
            None => {
                after.push(dm::DATA0);
                if size == 64 {
                    after.push(dm::DATA0 + 1);
                }
            }
        }
        let command = command::access_register(regno, flags);
        Ok(self.execute(&before, command, &after)?.map(|values| {
            values
                .iter()
                .enumerate()
                .fold(0, |acc, (i, &v)| acc | u64::from(v) << (32 * i))
        }))
    }

    /// Puts `program` in the program buffer, followed by `ebreak` where there is room.
    fn load_program(&mut self, program: &[u32]) -> Result<()> {
        let room_for_ebreak = program.len() < self.progbuf_size;
        if program.len() > self.progbuf_size || (!room_for_ebreak && !self.impebreak) {
            return Err(Error::Unsupported(
                "this access: the hart's program buffer is too small",
            ));
        }
        let mut words = program.to_vec();
        if room_for_ebreak {
            words.push(inst::EBREAK);
        }
        let mut ops = Vec::new();
        for (i, &word) in words.iter().enumerate() {
            if self.progbuf[i] != Some(word) {
                ops.push(DmiOp::Write(dm::PROGBUF0 + i as u32, word));
            }
        }
        if !ops.is_empty() {
            // Forget the cached words first, so a failed write leaves none trusted.
            for (i, _) in words.iter().enumerate() {
                self.progbuf[i] = None;
            }
            self.dmi.run(&ops)?;
            for (i, &word) in words.iter().enumerate() {
                self.progbuf[i] = Some(word);
            }
        }
        Ok(())
    }

    /// Runs `f` with `s0` and `s1` free for program-buffer code, putting their values
    /// back afterwards whether or not `f` succeeds.
    fn with_scratch<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let xlen = self.xlen()?;
        let s0 = self.read_gpr(S0, xlen)?;
        let s1 = self.read_gpr(S1, xlen)?;
        let result = f(self);
        let restored = self
            .access_register(Register::Gpr(S0).regno(), xlen, Some(s0), false)
            .and_then(|r| r.map_err(Error::from))
            .and_then(|_| {
                self.access_register(Register::Gpr(S1).regno(), xlen, Some(s1), false)?
                    .map_err(Error::from)
            });
        let value = result?;
        restored?;
        Ok(value)
    }

    fn read_gpr(&mut self, n: u8, xlen: u8) -> Result<u64> {
        self.access_register(Register::Gpr(n).regno(), xlen, None, false)?
            .map_err(Error::from)
    }

    // ----- Registers -----

    /// The selected hart's register width, 32 or 64. Found by trying a 64-bit abstract
    /// read of `s0` the first time, so the hart must be halted then.
    pub fn xlen(&mut self) -> Result<u8> {
        if let Some(xlen) = self.cache().xlen {
            return Ok(xlen);
        }
        let xlen = match self.access_register(Register::Gpr(S0).regno(), 64, None, false)? {
            Ok(_) => 64,
            Err(CommandError::NotSupported) => {
                self.access_register(Register::Gpr(S0).regno(), 32, None, false)?
                    .map_err(Error::from)?;
                32
            }
            Err(e) => return Err(e.into()),
        };
        self.cache().xlen = Some(xlen);
        Ok(xlen)
    }

    /// Reads a register of the selected hart, which must be halted.
    pub fn read_register(&mut self, reg: Register) -> Result<u64> {
        match reg {
            Register::Gpr(n) => {
                let xlen = self.xlen()?;
                self.read_gpr(n & 0x1F, xlen)
            }
            Register::Fpr(_) => self.access_fpr(reg, None),
            Register::Csr(number) => self.read_csr(number),
            Register::Pc => self.read_csr(csr::DPC),
        }
    }

    /// Writes a register of the selected hart, which must be halted. Writing `pc` sets
    /// where the hart resumes.
    pub fn write_register(&mut self, reg: Register, value: u64) -> Result<()> {
        match reg {
            Register::Gpr(n) => {
                let xlen = self.xlen()?;
                self.access_register(Register::Gpr(n & 0x1F).regno(), xlen, Some(value), false)?
                    .map_err(Error::from)
                    .map(drop)
            }
            Register::Fpr(_) => self.access_fpr(reg, Some(value)).map(drop),
            Register::Csr(number) => self.write_csr(number, value),
            Register::Pc => self.write_csr(csr::DPC, value),
        }
    }

    /// Reads or writes a floating-point register, 64 bits wide where the hart has them
    /// and 32 otherwise.
    fn access_fpr(&mut self, reg: Register, write: Option<u64>) -> Result<u64> {
        match self.access_register(reg.regno(), 64, write, false)? {
            Ok(value) => Ok(value),
            Err(CommandError::NotSupported) => self
                .access_register(reg.regno(), 32, write, false)?
                .map_err(|e| match e {
                    CommandError::NotSupported => {
                        Error::Unsupported("floating-point registers on this hart")
                    }
                    other => other.into(),
                }),
            Err(e) => Err(e.into()),
        }
    }

    /// Reads a CSR of the selected hart, which must be halted.
    pub fn read_csr(&mut self, number: u16) -> Result<u64> {
        self.csr(number, None)
    }

    /// Writes a CSR of the selected hart, which must be halted.
    pub fn write_csr(&mut self, number: u16, value: u64) -> Result<()> {
        self.csr(number, Some(value)).map(drop)
    }

    /// Reads or writes a CSR by abstract command, or with `csrr` and `csrw` in the
    /// program buffer where the hart only gives abstract access to GPRs.
    fn csr(&mut self, number: u16, write: Option<u64>) -> Result<u64> {
        let xlen = self.xlen()?;
        if self.cache().abstract_csr != Some(false) {
            match self.access_register(number & 0xFFF, xlen, write, false)? {
                Ok(value) => {
                    self.cache().abstract_csr = Some(true);
                    return Ok(value);
                }
                Err(CommandError::NotSupported) if self.cache().abstract_csr.is_none() => {
                    self.cache().abstract_csr = Some(false);
                }
                Err(CommandError::Exception) => {
                    return Err(Error::Target(format!(
                        "CSR {number:#05x} does not exist on this hart"
                    )));
                }
                Err(e) => return Err(e.into()),
            }
        }
        self.csr_by_program(number, write, xlen)
    }

    fn csr_by_program(&mut self, number: u16, write: Option<u64>, xlen: u8) -> Result<u64> {
        let s0 = Register::Gpr(S0).regno();
        self.with_scratch(|this| {
            let outcome = match write {
                Some(value) => {
                    this.load_program(&[inst::csrw(number, S0)])?;
                    this.access_register(s0, xlen, Some(value), true)?
                }
                None => {
                    this.load_program(&[inst::csrr(S0, number)])?;
                    // Run the program without a transfer, then read s0.
                    let command = command::access_register(0, command::POSTEXEC);
                    match this.execute(&[], command, &[])? {
                        Ok(_) => this.access_register(s0, xlen, None, false)?,
                        Err(e) => Err(e),
                    }
                }
            };
            outcome.map_err(|e| match e {
                CommandError::Exception => {
                    Error::Target(format!("CSR {number:#05x} does not exist on this hart"))
                }
                other => other.into(),
            })
        })
    }

    // ----- Triggers -----

    /// Number of triggers the selected hart has. It must be halted.
    pub fn trigger_count(&mut self) -> Result<usize> {
        if let Some(count) = self.cache().triggers {
            return Ok(count);
        }
        let xlen = self.xlen()?;
        let mut count = 0;
        while count < 64 {
            match self.write_csr(csr::TSELECT, count as u64) {
                Ok(()) => {}
                // A hart without triggers may not have tselect at all.
                Err(Error::Target(_)) if count == 0 => break,
                Err(e) => return Err(e),
            }
            if self.read_csr(csr::TSELECT)? != count as u64 {
                break;
            }
            if trigger::type_of(self.read_csr(csr::TDATA1)?, xlen) == 0 {
                break;
            }
            count += 1;
        }
        if count > 0 {
            self.write_csr(csr::TSELECT, 0)?;
        }
        self.cache().triggers = Some(count);
        Ok(count)
    }

    /// Sets trigger `slot` to halt the selected hart on `trigger`, in every privilege
    /// mode. The hart must be halted.
    pub fn set_trigger(&mut self, slot: usize, trigger: &Trigger) -> Result<()> {
        if slot >= self.trigger_count()? {
            return Err(Error::InvalidArgument("no trigger with that index"));
        }
        let (match_field, tdata2) = trigger.encode()?;
        let xlen = self.xlen()?;
        self.write_csr(csr::TSELECT, slot as u64)?;
        let kind_type = self.trigger_type(xlen)?;
        let control = trigger::header(kind_type, xlen)
            | trigger::ACTION_DEBUG
            | (match_field << trigger::MATCH_SHIFT)
            | trigger::M
            | trigger::S
            | trigger::U
            | trigger.kind.bits();
        self.write_csr(csr::TDATA1, 0)?;
        self.write_csr(csr::TDATA2, tdata2)?;
        self.write_csr(csr::TDATA1, control)?;
        // The fields are WARL: a trigger that can't match this way keeps other values.
        let checked = trigger::ACTION_MASK | trigger::MATCH_MASK | 0x7;
        let got = self.read_csr(csr::TDATA1)?;
        if got & checked != control & checked || trigger::type_of(got, xlen) != kind_type {
            self.write_csr(csr::TDATA1, 0)?;
            return Err(Error::Unsupported(
                "that kind of match on this hart's triggers",
            ));
        }
        if self.read_csr(csr::TDATA2)? != tdata2 {
            self.write_csr(csr::TDATA1, 0)?;
            return Err(Error::Unsupported(
                "that address range on this hart's triggers",
            ));
        }
        Ok(())
    }

    /// The address-match trigger type the selected trigger supports: `mcontrol6` where
    /// it has it, `mcontrol` otherwise.
    fn trigger_type(&mut self, xlen: u8) -> Result<u8> {
        let supported = match self.read_csr(csr::TINFO) {
            // tinfo reads 1 where the trigger doesn't exist, and some harts lack tinfo
            // altogether: then the type in tdata1 is all there is to go on.
            Ok(info) if info & 0xFFFF > 1 => info & 0xFFFF,
            Ok(_) | Err(Error::Target(_)) => {
                1 << trigger::type_of(self.read_csr(csr::TDATA1)?, xlen)
            }
            Err(e) => return Err(e),
        };
        if supported & (1 << trigger::TYPE_MCONTROL6) != 0 {
            Ok(trigger::TYPE_MCONTROL6)
        } else if supported & (1 << trigger::TYPE_MCONTROL) != 0 {
            Ok(trigger::TYPE_MCONTROL)
        } else {
            Err(Error::Unsupported("address triggers on this hart"))
        }
    }

    /// What trigger `slot` of the selected hart halts on, if it is set to halt on an
    /// address range. The hart must be halted.
    pub fn trigger(&mut self, slot: usize) -> Result<Option<Trigger>> {
        if slot >= self.trigger_count()? {
            return Err(Error::InvalidArgument("no trigger with that index"));
        }
        let xlen = self.xlen()?;
        self.write_csr(csr::TSELECT, slot as u64)?;
        let control = self.read_csr(csr::TDATA1)?;
        let kind_type = trigger::type_of(control, xlen);
        if !matches!(kind_type, trigger::TYPE_MCONTROL | trigger::TYPE_MCONTROL6)
            || control & trigger::ACTION_MASK != trigger::ACTION_DEBUG
        {
            return Ok(None);
        }
        let Some(kind) = TriggerKind::from_bits(control) else {
            return Ok(None);
        };
        let match_field = (control & trigger::MATCH_MASK) >> trigger::MATCH_SHIFT;
        Ok(Trigger::decode(
            kind,
            match_field,
            self.read_csr(csr::TDATA2)?,
        ))
    }

    /// Turns trigger `slot` of the selected hart off. The hart must be halted.
    pub fn clear_trigger(&mut self, slot: usize) -> Result<()> {
        if slot >= self.trigger_count()? {
            return Err(Error::InvalidArgument("no trigger with that index"));
        }
        self.write_csr(csr::TSELECT, slot as u64)?;
        self.write_csr(csr::TDATA1, 0)
    }

    // ----- Memory -----

    fn system_bus_fits(&self, address: u64, bytes: usize, count: usize) -> bool {
        if self.sbcs == 0 || !sbcs::supports(self.sbcs, bytes) {
            return false;
        }
        let end = address as u128 + (bytes * count) as u128;
        end <= 1u128 << sbcs::asize(self.sbcs)
    }

    fn can_use_program(&self) -> bool {
        self.progbuf_size >= 2 || (self.progbuf_size == 1 && self.impebreak)
    }

    /// Reads `count` units of `bytes` bytes (1, 2, 4 or 8) from `address`.
    fn read_units(&mut self, address: u64, bytes: usize, count: usize) -> Result<Vec<u64>> {
        if !address.is_multiple_of(bytes as u64) {
            return Err(Error::Unaligned {
                address,
                align: bytes as u32,
            });
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        if self.system_bus_fits(address, bytes, count) {
            self.system_bus_read(address, bytes, count)
        } else if self.can_use_program() {
            self.program_read(address, bytes, count)
        } else {
            Err(Error::Unsupported(
                "memory access without System Bus Access or a program buffer",
            ))
        }
    }

    /// Writes units of `bytes` bytes (1, 2, 4 or 8) to `address`.
    fn write_units(&mut self, address: u64, bytes: usize, data: &[u64]) -> Result<()> {
        if !address.is_multiple_of(bytes as u64) {
            return Err(Error::Unaligned {
                address,
                align: bytes as u32,
            });
        }
        if data.is_empty() {
            return Ok(());
        }
        for hart in &mut self.harts {
            hart.stale_code = true;
        }
        if self.system_bus_fits(address, bytes, data.len()) {
            self.system_bus_write(address, bytes, data)
        } else if self.can_use_program() {
            self.program_write(address, bytes, data)
        } else {
            Err(Error::Unsupported(
                "memory access without System Bus Access or a program buffer",
            ))
        }
    }

    // Every system bus access below writes its own address rather than relying on
    // sbautoincrement or sbreadondata: a DMI operation the transport repeats after a
    // busy answer then reads or writes the same location again, instead of moving on to
    // the next.
    //
    // An access still in progress when the next one arrives makes the module ignore that
    // one and all later ones until sbbusyerror is cleared. The batch is then sent again
    // with more time after each access, or in the end with one access per batch, which is
    // waited for however long it takes.

    /// How many system bus accesses to put in one batch.
    fn system_bus_batch(&self) -> usize {
        if self.sba_wait < MAX_SBA_WAIT {
            SBA_CHUNK
        } else {
            1
        }
    }

    fn system_bus_read(&mut self, address: u64, bytes: usize, count: usize) -> Result<Vec<u64>> {
        let mut out = Vec::with_capacity(count);
        while out.len() < count {
            let n = self.system_bus_batch().min(count - out.len());
            let batch_address = address + (out.len() * bytes) as u64;
            let (values, status) = self.system_bus_read_batch(batch_address, bytes, n)?;
            self.check_system_bus(status, address)?;
            if status & sbcs::SBBUSYERROR == 0 {
                out.extend(values);
                continue;
            }
            self.slow_system_bus()?;
            if n == 1 {
                // Only the result was read too soon. Reading the location again could
                // change it, where it is a peripheral's register.
                let mut ops = vec![DmiOp::Read(dm::SBDATA0)];
                if bytes == 8 {
                    ops.push(DmiOp::Read(dm::SBDATA1));
                }
                let parts = self.dmi.run(&ops)?;
                out.push(system_bus_value(&parts, bytes));
            }
        }
        Ok(out)
    }

    /// Reads up to [`SBA_CHUNK`] units in one batch. Returns them with the `sbcs` that says
    /// how it went.
    fn system_bus_read_batch(
        &mut self,
        address: u64,
        bytes: usize,
        count: usize,
    ) -> Result<(Vec<u64>, u32)> {
        let mut ops = vec![DmiOp::Write(
            dm::SBCS,
            sbcs::access(bytes) | sbcs::SBREADONADDR | sbcs::SBBUSYERROR | sbcs::SBERROR,
        )];
        for i in 0..count {
            self.push_system_bus_address(&mut ops, address + (i * bytes) as u64);
            ops.extend(std::iter::repeat_n(DmiOp::Read(dm::SBCS), self.sba_wait));
            ops.push(DmiOp::Read(dm::SBDATA0));
            if bytes == 8 {
                ops.push(DmiOp::Read(dm::SBDATA1));
            }
        }
        ops.push(DmiOp::Read(dm::SBCS));
        let reads = self.dmi.run(&ops)?;
        let status = self.wait_for_system_bus(reads[reads.len() - 1])?;
        let per = self.sba_wait + if bytes == 8 { 2 } else { 1 };
        let values = reads[..count * per]
            .chunks(per)
            .map(|unit| system_bus_value(&unit[self.sba_wait..], bytes))
            .collect();
        Ok((values, status))
    }

    fn system_bus_write(&mut self, address: u64, bytes: usize, data: &[u64]) -> Result<()> {
        let mut done = 0;
        while done < data.len() {
            let n = self.system_bus_batch().min(data.len() - done);
            let batch_address = address + (done * bytes) as u64;
            let batch = &data[done..done + n];
            let status = self.system_bus_write_batch(batch_address, bytes, batch)?;
            self.check_system_bus(status, address)?;
            if status & sbcs::SBBUSYERROR == 0 {
                done += n;
                continue;
            }
            self.slow_system_bus()?;
            if n == 1 {
                // Nothing was in progress for a lone write to collide with.
                return Err(Error::Target(
                    "the RISC-V system bus reports a collision that did not happen".into(),
                ));
            }
        }
        Ok(())
    }

    /// Writes up to [`SBA_CHUNK`] units in one batch. Returns the `sbcs` that says how it
    /// went.
    fn system_bus_write_batch(&mut self, address: u64, bytes: usize, data: &[u64]) -> Result<u32> {
        let mut ops = vec![DmiOp::Write(
            dm::SBCS,
            sbcs::access(bytes) | sbcs::SBBUSYERROR | sbcs::SBERROR,
        )];
        for (i, &value) in data.iter().enumerate() {
            self.push_system_bus_address(&mut ops, address + (i * bytes) as u64);
            if bytes == 8 {
                ops.push(DmiOp::Write(dm::SBDATA1, (value >> 32) as u32));
            }
            ops.push(DmiOp::Write(dm::SBDATA0, value as u32));
            ops.extend(std::iter::repeat_n(DmiOp::Read(dm::SBCS), self.sba_wait));
        }
        ops.push(DmiOp::Read(dm::SBCS));
        let reads = self.dmi.run(&ops)?;
        self.wait_for_system_bus(reads[reads.len() - 1])
    }

    fn push_system_bus_address(&self, ops: &mut Vec<DmiOp>, address: u64) {
        if sbcs::asize(self.sbcs) > 32 {
            ops.push(DmiOp::Write(dm::SBADDRESS1, (address >> 32) as u32));
        }
        ops.push(DmiOp::Write(dm::SBADDRESS0, address as u32));
    }

    /// Waits for the system bus access in progress to finish, given the latest `sbcs`, and
    /// returns the `sbcs` that says it has.
    fn wait_for_system_bus(&mut self, mut status: u32) -> Result<u32> {
        let start = Instant::now();
        while status & sbcs::SBBUSY != 0 {
            if start.elapsed() >= self.timeout {
                return Err(Error::Timeout("the RISC-V system bus"));
            }
            status = self.dmi.read(dm::SBCS)?;
        }
        Ok(status)
    }

    /// After an access arrived while the bus was still busy with the one before: clears the
    /// error and gives each access more time from now on.
    fn slow_system_bus(&mut self) -> Result<()> {
        self.dmi
            .write(dm::SBCS, sbcs::SBBUSYERROR | sbcs::SBERROR)?;
        self.sba_wait = (2 * self.sba_wait + 1).min(MAX_SBA_WAIT);
        Ok(())
    }

    /// Turns an error in `sbcs` into an error naming the address, clearing it.
    fn check_system_bus(&mut self, status: u32, address: u64) -> Result<()> {
        let reason = match sbcs::error(status) {
            0 => return Ok(()),
            1 => "the system bus access timed out",
            2 => "nothing answers at that address on the system bus",
            3 => "the system bus access was misaligned",
            4 => "the system bus does not support that access size",
            _ => "the system bus access failed",
        };
        self.dmi
            .write(dm::SBCS, sbcs::SBBUSYERROR | sbcs::SBERROR)?;
        Err(Error::MemoryFault {
            address,
            reason: reason.into(),
        })
    }

    fn program_address(&mut self, address: u64, bytes: usize, count: usize) -> Result<u8> {
        let xlen = self.xlen()?;
        let end = address as u128 + (bytes * count) as u128;
        if bytes == 8 && xlen == 32 {
            return Err(Error::Unsupported("64-bit memory access on a 32-bit hart"));
        }
        if end > 1u128 << xlen {
            return Err(Error::AddressOutOfRange(address));
        }
        Ok(xlen)
    }

    fn program_read(&mut self, address: u64, bytes: usize, count: usize) -> Result<Vec<u64>> {
        let xlen = self.program_address(address, bytes, count)?;
        self.with_scratch(|this| {
            this.load_program(&[inst::load(S1, S0, bytes, xlen)])?;
            let mut out = Vec::with_capacity(count);
            for i in 0..count {
                let at = address + (i * bytes) as u64;
                // Load s0 with the address and run the load into s1; then read s1.
                this.access_register(Register::Gpr(S0).regno(), xlen, Some(at), true)?
                    .map_err(|e| memory_error(e, "reading", at))?;
                out.push(this.read_gpr(S1, xlen)?);
            }
            Ok(out)
        })
    }

    fn program_write(&mut self, address: u64, bytes: usize, data: &[u64]) -> Result<()> {
        let xlen = self.program_address(address, bytes, data.len())?;
        self.with_scratch(|this| {
            this.load_program(&[inst::store(S1, S0, bytes)])?;
            for (i, &value) in data.iter().enumerate() {
                let at = address + (i * bytes) as u64;
                // Load s0 with the address, then s1 with the value and run the store.
                this.access_register(Register::Gpr(S0).regno(), xlen, Some(at), false)?
                    .map_err(Error::from)?;
                this.access_register(Register::Gpr(S1).regno(), xlen, Some(value), true)?
                    .map_err(|e| memory_error(e, "writing", at))?;
            }
            Ok(())
        })
    }

    /// Clears sticky errors left by a failed access: `cmderr` and the system bus errors.
    pub fn clear_errors(&mut self) -> Result<()> {
        let mut ops = vec![DmiOp::Write(dm::ABSTRACTCS, abstractcs::CMDERR)];
        if self.sbcs != 0 {
            ops.push(DmiOp::Write(dm::SBCS, sbcs::SBBUSYERROR | sbcs::SBERROR));
        }
        self.dmi.run(&ops).map(drop)
    }

    /// The number of `data` registers.
    pub fn data_count(&self) -> usize {
        self.datacount
    }
}

/// The value of a unit of `bytes` bytes read as `sbdata0` and, for 8 bytes, `sbdata1`.
fn system_bus_value(parts: &[u32], bytes: usize) -> u64 {
    let value = parts
        .iter()
        .enumerate()
        .fold(0, |acc, (i, &v)| acc | u64::from(v) << (32 * i));
    if bytes == 8 {
        value
    } else {
        value & ((1 << (bytes * 8)) - 1)
    }
}

/// Turns a failed program-buffer memory access into an error naming the address.
fn memory_error(e: CommandError, doing: &str, address: u64) -> Error {
    match e {
        CommandError::Exception => Error::MemoryFault {
            address,
            reason: format!("{doing} it raised an exception on the hart"),
        },
        other => other.into(),
    }
}

impl<D: Dmi> MemoryAccess for DebugModule<D> {
    fn read_block_u32(&mut self, address: u64, out: &mut [u32]) -> Result<()> {
        let values = self.read_units(address, 4, out.len())?;
        for (o, v) in out.iter_mut().zip(values) {
            *o = v as u32;
        }
        Ok(())
    }

    fn write_block_u32(&mut self, address: u64, data: &[u32]) -> Result<()> {
        let values: Vec<u64> = data.iter().map(|&v| u64::from(v)).collect();
        self.write_units(address, 4, &values)
    }

    fn read_block_u16(&mut self, address: u64, out: &mut [u16]) -> Result<()> {
        let values = self.read_units(address, 2, out.len())?;
        for (o, v) in out.iter_mut().zip(values) {
            *o = v as u16;
        }
        Ok(())
    }

    fn write_block_u16(&mut self, address: u64, data: &[u16]) -> Result<()> {
        let values: Vec<u64> = data.iter().map(|&v| u64::from(v)).collect();
        self.write_units(address, 2, &values)
    }

    fn read_block_u8(&mut self, address: u64, out: &mut [u8]) -> Result<()> {
        let values = self.read_units(address, 1, out.len())?;
        for (o, v) in out.iter_mut().zip(values) {
            *o = v as u8;
        }
        Ok(())
    }

    fn write_block_u8(&mut self, address: u64, data: &[u8]) -> Result<()> {
        let values: Vec<u64> = data.iter().map(|&v| u64::from(v)).collect();
        self.write_units(address, 1, &values)
    }

    fn recover(&mut self) -> Result<()> {
        self.clear_errors()
    }
}
