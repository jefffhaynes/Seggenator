//! The engine's public data types.
//!
//! Every type here is plain data with `serde` support, so an API layer can return it as
//! JSON unchanged. Field names are `snake_case`; enums with data are internally tagged with
//! a `kind` (or, for events, `type`) field.

use std::fmt;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use dseg_core::cortex_m::CoreRegister;
use dseg_core::riscv::Register as RiscvRegister;
use serde::{Deserialize, Serialize};

/// Stable identifier of a probe, such as `hs-3F2A11`: a short kind prefix and the
/// probe's serial number. The same probe keeps its id across unplugging and replugging.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProbeId(pub String);

impl fmt::Display for ProbeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for ProbeId {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

/// Identifier of an open session, unique for the lifetime of the [`Engine`](crate::Engine).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub u32);

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Index of a core within its target, from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CoreId(pub u8);

impl fmt::Display for CoreId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// How the engine talks to a probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeKind {
    /// A CMSIS-DAP v2 probe over USB bulk endpoints.
    CmsisDap,
    /// An ST-LINK/V2 or V3, including those built into ST boards, over USB.
    StLink,
    /// A SEGGER J-Link over USB, driven through its SWD bit I/O command.
    JLink,
    /// The built-in simulator.
    Simulated,
    /// A recorded USB session played back.
    Replay,
}

/// A probe the engine can open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeDescriptor {
    /// Stable id.
    pub id: ProbeId,
    /// Product name, such as `probe-hs` or `Raspberry Pi Debug Probe`.
    pub name: String,
    /// How the engine talks to it.
    pub kind: ProbeKind,
    /// USB vendor id.
    pub vendor_id: Option<u16>,
    /// USB product id.
    pub product_id: Option<u16>,
    /// Serial number.
    pub serial_number: Option<String>,
    /// USB bus and port path, such as `1-4.2`.
    pub location: Option<String>,
    /// The session that has the probe open, if any.
    pub session: Option<SessionId>,
}

/// What a probe can do, known once it is open.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeCapabilities {
    /// Serial Wire Debug.
    pub swd: bool,
    /// JTAG.
    pub jtag: bool,
    /// Serial Wire Output capture.
    pub swo: bool,
    /// The probe measures the target's reference voltage.
    pub target_voltage: bool,
    /// The probe can switch power to the target.
    pub target_power: bool,
    /// The probe can poll RTT buffers itself and stream them.
    pub probe_side_rtt: bool,
}

/// Details of an open probe.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeInfo {
    /// Firmware version string, when the probe reports one.
    pub firmware: Option<String>,
    /// Wire protocol and version, such as `CMSIS-DAP 2.1.0`.
    pub protocol: String,
    /// What the probe can do.
    pub capabilities: ProbeCapabilities,
    /// The SWD clock in use, in Hz, when known.
    pub clock_hz: Option<u32>,
}

/// What a memory region holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    /// Read-write memory.
    Ram,
    /// Flash, programmed through [`Session::flash`](crate::Session::flash).
    Flash,
    /// Read-only memory.
    Rom,
    /// Memory-mapped peripherals.
    Peripheral,
}

/// One region of the target's address space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRegion {
    /// Name, such as `SRAM`.
    pub name: String,
    /// What it holds.
    pub kind: MemoryKind,
    /// First address.
    pub start: u64,
    /// Size in bytes.
    pub size: u64,
    /// For flash with uniform sectors, the sector size.
    pub erase_size: Option<u32>,
}

/// An address range whose writes cannot be undone.
///
/// Writes that overlap a guarded range are refused with
/// [`Error::Guarded`](crate::Error::Guarded) unless the caller passes the range back to
/// [`Session::write_memory_guarded`](crate::Session::write_memory_guarded), which it should
/// do only after a person has confirmed the consequence.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GuardedRange {
    /// First address.
    pub start: u64,
    /// Size in bytes.
    pub size: u64,
    /// What lives there, such as `STM32F4 option bytes`.
    pub what: String,
    /// What a write can make impossible, in plain words.
    pub consequence: String,
}

/// One core of a target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreInfo {
    /// Index.
    pub id: CoreId,
    /// Name within the chip, such as `core0`, or `hart0` on RISC-V.
    pub name: String,
    /// Core type, such as `Cortex-M4`, or the ISA a RISC-V hart reports, such as
    /// `RV32IMAC`.
    pub core_type: String,
    /// Architecture, such as `armv7e-m`, or `rv32` or `rv64`.
    pub arch: String,
    /// The raw `CPUID` register; 0 on RISC-V.
    pub cpuid: u32,
    /// Whether it has a floating-point unit.
    pub has_fpu: bool,
    /// Number of hardware breakpoints. A RISC-V hart's breakpoints and watchpoints share
    /// its triggers, and both fields give how many it has.
    pub breakpoints: u8,
    /// Number of data watchpoints.
    pub watchpoints: u8,
    /// Every register [`Session::read_registers`](crate::Session::read_registers) accepts.
    pub registers: Vec<Register>,
}

/// The attached chip.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetInfo {
    /// Chip name, such as `nRF52840`, `Cortex-M4 (unknown chip)` or
    /// `RV32IMAC (unknown chip)`.
    pub chip: String,
    /// Family key, such as `nrf52`, when the chip was recognised; `riscv` for RISC-V
    /// targets.
    pub family: Option<String>,
    /// Silicon vendor, when the chip was recognised.
    pub vendor: Option<String>,
    /// `DPIDR` of the debug port; for a RISC-V target, the JTAG IDCODE of its debug
    /// transport.
    pub dpidr: u32,
    /// The cores.
    pub cores: Vec<CoreInfo>,
    /// The memory map, sorted by address.
    pub memory: Vec<MemoryRegion>,
    /// Ranges whose writes are irreversible.
    pub guarded: Vec<GuardedRange>,
    /// Where the description came from when not from a built-in family, such as
    /// `CMSIS-Pack Keil.STM32L4xx_DFP 3.1.0`.
    pub source: Option<String>,
}

/// Whether a core is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    /// Executing.
    Running,
    /// Halted in debug state.
    Halted,
    /// Sleeping (WFI or WFE) and not halted.
    Sleeping,
    /// Locked up after an unrecoverable fault; only a reset recovers it.
    LockedUp,
    /// Held in reset by the session, until its next reset or resume.
    InReset,
    /// The target stopped answering, as it does without power. The session goes on once it
    /// answers again.
    Unreachable,
    /// Not known yet, or the probe stopped answering.
    Unknown,
}

/// A fault exception.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FaultKind {
    /// HardFault, including faults escalated to it.
    HardFault,
    /// MemManage fault (MPU violation).
    MemManage,
    /// BusFault.
    BusFault,
    /// UsageFault.
    UsageFault,
    /// SecureFault.
    SecureFault,
}

/// Why a core stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HaltReason {
    /// A halt request from a client.
    Request,
    /// A single step completed.
    Step,
    /// A hardware breakpoint or a `BKPT` instruction at `address`.
    Breakpoint {
        /// Address of the breakpoint instruction.
        address: u64,
    },
    /// A data watchpoint matched.
    Watchpoint {
        /// The watched address, when the engine could tell which comparator matched.
        address: Option<u64>,
    },
    /// The core took a fault and vector catch halted it on entry to the handler.
    Fault {
        /// The fault taken.
        fault: FaultKind,
    },
    /// The core locked up (it is not in debug state, but it is not executing either).
    Lockup,
    /// The core halted at the reset vector after a reset.
    ResetCatch,
    /// An external debug request, for example from another core.
    External,
    /// The core is halted for a reason the engine could not determine.
    Unknown,
}

/// The state of one core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreState {
    /// Which core.
    pub id: CoreId,
    /// Whether it runs.
    pub run: RunState,
    /// Why it last stopped, while it is halted or locked up.
    pub halt_reason: Option<HaltReason>,
    /// The program counter, while it is halted.
    pub pc: Option<u64>,
}

/// A snapshot of a session, cheap to get from [`Session::state`](crate::Session::state).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionState {
    /// The session.
    pub session: SessionId,
    /// The probe it runs on.
    pub probe: ProbeId,
    /// `false` once the probe is lost or the session is closed.
    pub attached: bool,
    /// Target reference voltage, on probes that measure it.
    pub target_voltage_mv: Option<u16>,
    /// Every core.
    pub cores: Vec<CoreState>,
    /// When this snapshot was taken, in microseconds since the Unix epoch.
    pub updated_us: u64,
}

/// How to reset the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetKind {
    /// Reset and let the target run.
    Run,
    /// Reset and halt every core at its reset vector.
    Halt,
    /// Drive the reset line and keep it asserted. Any other reset releases it.
    Hold,
}

/// What a reset did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResetReport {
    /// The session after the reset.
    pub state: SessionState,
    /// Set when the chip was not reset but core 0 was started again from the vector table
    /// at this address, as on the STM32N6, where a reset would close debug access: `VTOR`,
    /// `MSP` and `PC` come from the table, the core's special registers take their reset
    /// values, SysTick stops and every interrupt is disabled and cleared. Memory and the
    /// other peripherals keep their state.
    pub restarted_from: Option<u64>,
}

/// A core register, written in JSON as its lowercase name.
///
/// Cortex-M cores have `r0` to `r12`, `sp`, `lr`, `pc`, `xpsr`, `msp`, `psp`, `primask`,
/// `basepri`, `faultmask`, `control`, `fpscr` and `s0` to `s31`. RISC-V harts have `x0` to
/// `x31` under their ABI names (`zero`, `ra`, `sp`, `a0` and so on; `x5` and `fp` work
/// too), `pc`, `f0` to `f31` where the hart has floating point, and CSRs by name (`mstatus`,
/// `mcause`) or number (`csr0x342`).
///
/// A name both architectures use parses as the Cortex-M register; a session on a RISC-V
/// hart takes it by name, so `sp`, `pc` and `s0` mean the hart's own, and `lr` means `ra`.
/// For the same reason two registers are equal, and hash and sort, by name: `sp` parsed
/// from a client's request equals the `sp` in a RISC-V core's register list.
#[derive(Clone, Copy, Debug)]
pub enum Register {
    /// A Cortex-M core register.
    Arm(CoreRegister),
    /// A RISC-V hart register.
    RiscV(RiscvRegister),
}

impl Register {
    /// The program counter.
    pub const PC: Self = Self::Arm(CoreRegister::Pc);
    /// The current stack pointer.
    pub const SP: Self = Self::Arm(CoreRegister::Sp);
    /// The link register (`ra` on RISC-V).
    pub const LR: Self = Self::Arm(CoreRegister::Lr);
    /// The program status register.
    pub const XPSR: Self = Self::Arm(CoreRegister::Xpsr);
    /// The main stack pointer.
    pub const MSP: Self = Self::Arm(CoreRegister::Msp);
    /// The process stack pointer.
    pub const PSP: Self = Self::Arm(CoreRegister::Psp);

    /// The register's name, as JSON writes it.
    pub fn name(&self) -> String {
        match self {
            Register::Arm(r) => r.name(),
            Register::RiscV(r) => r.name(),
        }
    }

    /// The Cortex-M register this names, if any.
    pub fn arm(self) -> Option<CoreRegister> {
        match self {
            Register::Arm(r) => Some(r),
            Register::RiscV(r) => r.name().parse().ok(),
        }
    }

    /// The RISC-V register this names, if any.
    pub fn riscv(self) -> Option<RiscvRegister> {
        match self {
            Register::RiscV(r) => Some(r),
            Register::Arm(CoreRegister::Lr) => Some(RiscvRegister::Gpr(1)),
            Register::Arm(r) => RiscvRegister::from_name(&r.name()),
        }
    }
}

impl PartialEq for Register {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Register::Arm(a), Register::Arm(b)) => a == b,
            (Register::RiscV(a), Register::RiscV(b)) => a.name() == b.name(),
            _ => self.name() == other.name(),
        }
    }
}

impl Eq for Register {}

impl std::hash::Hash for Register {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name().hash(state);
    }
}

impl PartialOrd for Register {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Register {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.name().cmp(&other.name())
    }
}

impl fmt::Display for Register {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

impl FromStr for Register {
    type Err = crate::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Ok(r) = s.parse::<CoreRegister>() {
            return Ok(Register::Arm(r));
        }
        RiscvRegister::from_name(s)
            .map(Register::RiscV)
            .ok_or_else(|| crate::Error::InvalidArgument(format!("`{s}` is not a register name")))
    }
}

impl Serialize for Register {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.name())
    }
}

impl<'de> Deserialize<'de> for Register {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        name.parse().map_err(serde::de::Error::custom)
    }
}

/// A register and its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterValue {
    /// The register.
    pub register: Register,
    /// Its value. Cortex-M and RV32 registers are 32 bits wide, RV64 registers 64.
    pub value: u64,
}

/// A breakpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Breakpoint {
    /// Instruction address.
    pub address: u64,
    /// The FPB comparator holding it, or `None` for a software breakpoint: a `BKPT`
    /// instruction written over the code in RAM, used where the FPB cannot match (FPB
    /// revision 1, as on the Cortex-M3 and M4, only matches code below `0x2000_0000`).
    /// Software breakpoints live in shared memory, so any core that runs the code stops.
    pub comparator: Option<u8>,
}

/// Which accesses a watchpoint catches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchKind {
    /// Reads.
    Read,
    /// Writes.
    Write,
    /// Reads and writes.
    ReadWrite,
}

/// A data watchpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Watchpoint {
    /// First watched address.
    pub address: u64,
    /// Watched length in bytes.
    pub len: u32,
    /// Which accesses it catches.
    pub kind: WatchKind,
    /// The comparator holding it.
    pub comparator: u8,
}

/// One cause bit of a fault status register.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FaultCause {
    /// Register: `MMFSR`, `BFSR`, `UFSR`, `HFSR` or `SFSR`.
    pub register: String,
    /// Architectural bit name, such as `DIVBYZERO`.
    pub name: String,
    /// Plain-words meaning.
    pub description: String,
}

/// Raw fault status registers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FaultRegisters {
    /// Configurable fault status.
    pub cfsr: u32,
    /// HardFault status.
    pub hfsr: u32,
    /// MemManage fault address, when valid.
    pub mmfar: Option<u64>,
    /// BusFault address, when valid.
    pub bfar: Option<u64>,
    /// Secure fault status, on cores with the Security Extension.
    pub sfsr: Option<u32>,
    /// Secure fault address, when valid.
    pub sfar: Option<u64>,
}

/// Which stack an exception frame is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackKind {
    /// Main stack (MSP).
    Main,
    /// Process stack (PSP).
    Process,
}

/// Registers stacked on exception entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExceptionFrame {
    /// Address of the frame.
    pub address: u64,
    /// Stack it is on.
    pub stack: StackKind,
    /// Stacked R0.
    pub r0: u32,
    /// Stacked R1.
    pub r1: u32,
    /// Stacked R2.
    pub r2: u32,
    /// Stacked R3.
    pub r3: u32,
    /// Stacked R12.
    pub r12: u32,
    /// Stacked LR.
    pub lr: u32,
    /// Stacked PC: the faulting instruction for precise faults.
    pub pc: u32,
    /// Stacked xPSR.
    pub xpsr: u32,
    /// Whether the frame holds FP registers too.
    pub fp_context: bool,
    /// Stack pointer before the exception.
    pub sp_before: u64,
}

/// A decoded fault, from [`Session::diagnose_fault`](crate::Session::diagnose_fault).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FaultReport {
    /// The core.
    pub core: CoreId,
    /// Active exception number (IPSR); 0 in Thread mode.
    pub exception: u16,
    /// The fault being handled, if the active exception is a fault.
    pub fault: Option<FaultKind>,
    /// Whether the core is locked up.
    pub locked_up: bool,
    /// Every cause bit set, HardFault causes first.
    pub causes: Vec<FaultCause>,
    /// Raw registers.
    pub registers: FaultRegisters,
    /// `EXC_RETURN`, when the core is in a handler.
    pub exc_return: Option<u32>,
    /// The stacked frame of the code that faulted.
    pub frame: Option<ExceptionFrame>,
    /// One plain sentence summing it up.
    pub summary: String,
}

/// Loadable data for [`Session::flash`](crate::Session::flash).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    /// Load address.
    pub address: u64,
    /// Bytes.
    #[serde(with = "hex_bytes")]
    pub data: Vec<u8>,
}

/// Options for [`Session::flash`](crate::Session::flash). Fields missing from JSON take
/// their default values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlashOptions {
    /// Read back and compare after programming.
    pub verify: bool,
    /// Erase the whole flash first instead of only the sectors the image touches. Bytes
    /// outside the image are lost.
    pub erase_all: bool,
    /// Skip sectors whose contents already match the image.
    pub skip_unchanged: bool,
    /// Reset afterwards; `None` leaves the cores halted, with registers changed by the
    /// flash routines.
    pub reset_after: Option<ResetKind>,
    /// Guarded ranges a person has confirmed the image may write. An image that touches
    /// any other guarded range is refused with [`Error::Guarded`](crate::Error::Guarded)
    /// before anything is erased.
    pub allow_guarded: Vec<GuardedRange>,
}

impl Default for FlashOptions {
    fn default() -> Self {
        Self {
            verify: true,
            erase_all: false,
            skip_unchanged: true,
            reset_after: Some(ResetKind::Run),
            allow_guarded: Vec::new(),
        }
    }
}

/// Phase of a flash operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlashPhase {
    /// Comparing the image with what is already in flash.
    Compare,
    /// Erasing.
    Erase,
    /// Programming.
    Program,
    /// Reading back.
    Verify,
}

/// Progress of a flash operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlashProgress {
    /// Current phase.
    pub phase: FlashPhase,
    /// Bytes done in this phase.
    pub done: u64,
    /// Bytes in this phase.
    pub total: u64,
}

/// Result of a flash operation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlashReport {
    /// Bytes programmed.
    pub bytes_programmed: u64,
    /// Sectors erased.
    pub sectors_erased: u32,
    /// Sectors skipped because they already matched.
    pub sectors_skipped: u32,
    /// Whether the result was read back and matched.
    pub verified: bool,
    /// Wall time in milliseconds.
    pub elapsed_ms: u64,
    /// The image went into RAM rather than flash: the chip has no flash driver and every
    /// segment lies in RAM (the way programs run on an STM32N6, which has no internal
    /// flash).
    #[serde(default)]
    pub in_ram: bool,
    /// For an image loaded into RAM and started (or set up to start), the address its
    /// reset handler begins at.
    #[serde(default)]
    pub entry: Option<u64>,
    /// `reset_after` was asked for but not done, because a reset would close the chip's
    /// debug access (the STM32N6): the cores were left halted where the flash routines
    /// stopped.
    #[serde(default)]
    pub reset_skipped: bool,
}

/// Something that happened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// When the engine saw it, in microseconds since the Unix epoch.
    pub at_us: u64,
    /// The session it belongs to; `None` for engine-wide events.
    pub session: Option<SessionId>,
    /// What happened.
    #[serde(flatten)]
    pub kind: EventKind,
}

/// What happened, in an [`Event`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventKind {
    /// A session was opened on a probe.
    SessionOpened {
        /// The probe.
        probe: ProbeId,
    },
    /// The session was closed.
    SessionClosed,
    /// A core stopped.
    Halted {
        /// The core.
        core: CoreId,
        /// Why.
        reason: HaltReason,
        /// Where, when known.
        pc: Option<u64>,
    },
    /// A core started running.
    Resumed {
        /// The core.
        core: CoreId,
    },
    /// The target was reset, by a client or by itself (watchdog, reset button).
    Reset {
        /// The reset a client asked for, or `None` when the target reset by itself.
        kind: Option<ResetKind>,
    },
    /// The target stopped answering while the probe still does: it lost power, its cable
    /// came loose, or it sleeps too deeply for its debug port to run.
    ContactLost {
        /// What failed.
        message: String,
    },
    /// The target answers again after [`ContactLost`](Self::ContactLost). Breakpoints and
    /// watchpoints are set again if it had lost them.
    ContactRestored,
    /// The target reference voltage changed.
    TargetVoltage {
        /// New voltage.
        millivolts: u16,
    },
    /// The probe stopped answering; the session is no longer usable.
    ProbeLost {
        /// What failed.
        message: String,
    },
}

/// Microseconds since the Unix epoch.
pub(crate) fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

/// Serialises bytes as a lowercase hex string.
mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            s.push_str(&format!("{b:02x}"));
        }
        serializer.serialize_str(&s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(deserializer)?;
        if s.len() % 2 != 0 {
            return Err(serde::de::Error::custom("hex string has an odd length"));
        }
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(serde::de::Error::custom))
            .collect()
    }
}
