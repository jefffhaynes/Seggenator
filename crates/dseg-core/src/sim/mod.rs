//! A simulated target behind the [`Probe`] trait.
//!
//! [`SimTarget`] models an ADIv5 SW-DP with one AHB MEM-AP (APSEL 0) in front of a 32-bit
//! address space holding word-addressed RAM and the Cortex-M debug registers. It is precise
//! where host code is easy to get wrong (DP banking, power-up acknowledges, sticky errors,
//! MEM-AP auto-increment wrapping at 1 KiB) and deliberately simple elsewhere:
//!
//! - MEM-AP accesses of 8, 16 and 32 bits are supported, without packed transfers.
//! - The core does not execute code. What resuming it does depends on [`RunMode`]:
//!   - [`RunMode::CallReturn`] (the default) behaves as though the code at PC were a
//!     function that returns [`SimTarget::call_result`] at once: R0 takes that value, PC
//!     takes the value of LR and the core halts again. Each such call is recorded in
//!     [`SimTarget::calls`]. Flash algorithm tests use this.
//!   - [`RunMode::FreeRun`] leaves the core running until something halts it: a halt
//!     request, or a test calling [`SimTarget::execute_to`] (which honours FPB
//!     breakpoints) or [`SimTarget::raise_fault`] (which honours vector catch).
//!   - [`RunMode::Execute`] runs the code at PC with an ARMv6-M interpreter
//!     until a `BKPT` instruction or an FPB breakpoint halts the core, or an
//!     instruction faults. A fault is taken as a HardFault: with its vector catch set
//!     the core halts on the handler, otherwise it locks up. Each such run is recorded
//!     in [`SimTarget::calls`]. Tests of real flash algorithms use this.
//! - A single step advances PC by 2, or runs one instruction in [`RunMode::Execute`].
//! - `DFSR` records why the core halted, FPB and DWT registers report six code
//!   comparators and four watchpoint comparators, and `MVFR0` reports an FPU, as a
//!   Cortex-M4F would.
//! - Some code does run, natively: resuming the core at an entry point of the flash copy
//!   routine in [`crate::flash::stub`] (when that routine is in simulated RAM) carries out
//!   the copy, and resuming it at a boot ROM function of the chip model runs that
//!   function. Both then return to LR and halt, whatever the [`RunMode`].
//!
//! [`SimTarget::with_chip`] adds a chip model from [`chips`]: identification registers,
//! a flash controller and, for the RP2040, a multi-drop debug port that answers only after
//! a `TARGETSEL` write selects it.
//!
//! [`SharedSim`] puts a simulator behind a mutex, so that a test can change target memory
//! (as firmware would) while the host is reading it through a probe.
//!
//! [`FrameLoopback`] wraps any [`Probe`] in the wire protocol, playing the part of probe
//! firmware, so that [`ProtocolProbe`](crate::ProtocolProbe) can be tested end to end.
//!
//! [`jtag::SimChain`] is a JTAG scan chain of simulated devices behind the [`Probe`]
//! trait, for the host's JTAG layer. [`riscv::SimDtm`] is a RISC-V JTAG Debug Transport
//! Module for such a chain, with a [`riscv::SimDebugModule`] and its harts behind it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use dseg_proto::{
    Access, Ack, Capabilities, Command, FirmwareVersion, Port, ProbeInfo, ReadValues, Request,
    Response, Status, TransferOp, TransferResult, Wire,
};

use crate::cortex_m::{self, dfsr, fpb, regs as scs};
use crate::flash::stub;
use crate::probe::{Probe, Transport};
use crate::{Error, Result};

pub mod chips;
pub mod jtag;
pub mod riscv;
mod thumb;

use chips::CoreConfig;
pub use chips::{Nrf52Sim, Rp2040Sim, SimChip, SimFlash, SimWdt, Stm32F4Sim, XipState};

/// DPIDR reported by the simulated debug port: an Arm SW-DP, DPv1.
pub const SIM_DPIDR: u32 = 0x2BA0_1477;

/// IDR reported by the simulated MEM-AP: an Arm AHB-AP.
pub const SIM_AP_IDR: u32 = 0x2477_0011;

/// CPUID reported by the simulated core: Cortex-M4 r0p1.
pub const SIM_CPUID: u32 = 0x410F_C241;

const CTRL_CDBGPWRUPREQ: u32 = 1 << 28;
const CTRL_CSYSPWRUPREQ: u32 = 1 << 30;
const CTRL_STICKYERR: u32 = 1 << 5;
const CTRL_STICKYCMP: u32 = 1 << 4;
const CTRL_STICKYORUN: u32 = 1 << 1;
const CTRL_WDATAERR: u32 = 1 << 7;

const ABORT_STKCMPCLR: u32 = 1 << 1;
const ABORT_STKERRCLR: u32 = 1 << 2;
const ABORT_WDERRCLR: u32 = 1 << 3;
const ABORT_ORUNERRCLR: u32 = 1 << 4;

/// `FP_CTRL` of the simulated core: FPB revision 1, six code and two literal comparators.
pub const SIM_FP_CTRL: u32 = 0x0000_0260;

/// `DWT_CTRL` of the simulated core: four comparators.
pub const SIM_DWT_CTRL: u32 = 0x4000_0000;

/// `MVFR0` of the simulated core: single-precision FPU, as on a Cortex-M4F.
pub const SIM_MVFR0: u32 = 0x1011_0021;

/// What resuming the simulated core does. See the [module docs](self).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RunMode {
    /// Resuming runs a simulated function call that returns at once and halts again.
    #[default]
    CallReturn,
    /// Resuming leaves the core running until a halt request or a test event.
    FreeRun,
    /// Resuming runs the code at PC, instruction by instruction, until a breakpoint or a
    /// fault, or until [`EXECUTE_BUDGET`] instructions have run (the core then keeps
    /// running until a halt request).
    Execute,
}

/// Most instructions one resume runs in [`RunMode::Execute`].
pub const EXECUTE_BUDGET: u64 = 20_000_000;

/// `HFSR.FORCED`: a fault escalated to HardFault.
const HFSR_FORCED: u32 = 1 << 30;

/// How natively run code ended.
#[derive(Clone, Copy, Debug)]
enum Outcome {
    /// It returned this R0.
    Returned(u32),
    /// It never returns: the core keeps running.
    Hung,
}

/// Status condition the flash copy routine waits on.
#[derive(Clone, Copy, Debug)]
enum Wait {
    Bit0Set,
    Bit16Clear,
}

/// Registers of one simulated call, captured when the core was resumed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimCall {
    /// R0 to R15 at the moment of the resume.
    pub regs: [u32; 16],
    /// xPSR at the moment of the resume.
    pub xpsr: u32,
}

/// A simulated debug probe with a target attached. See the [module docs](self).
#[derive(Debug, Clone)]
pub struct SimTarget {
    connected: Option<Wire>,
    clock_hz: u32,
    reset_asserted: bool,
    ctrl_stat: u32,
    select: u32,
    csw: u32,
    tar: u32,
    memory: BTreeMap<u32, u32>,
    core: SimCore,
    fpb_enabled: bool,
    chip: SimChip,
    config: CoreConfig,
    /// On a multi-drop bus, whether the debug port is selected.
    dp_selected: bool,
    powered: bool,
    /// The debug port has lost track of the wire protocol and answers nothing until a line
    /// reset.
    out_of_step: bool,
    /// Raw bit sequences sent with [`Probe::swj_sequence`], in order.
    pub sequences: Vec<(u16, Vec<u8>)>,
    /// Calls simulated by resuming the core, in order.
    pub calls: Vec<SimCall>,
    /// Value a simulated call returns in R0.
    pub call_result: u32,
    /// Number of system resets requested through AIRCR.
    pub resets: u32,
    /// What resuming the core does.
    pub run_mode: RunMode,
    /// The probe is unplugged: everything asked of it fails in the transport, until it is
    /// plugged in again. The target keeps its state.
    pub unplugged: bool,
    /// Debug access is closed, as on an STM32N6 after a reset or after the debug domain
    /// powered down: access-port transfers fault while the debug port still answers.
    /// Only a new simulator (a power cycle) opens it again.
    pub debug_closed: bool,
    /// Number of access-port transfers that fault after each system reset, as on chips
    /// whose memory bus is unavailable for a moment while they come out of reset.
    pub faults_after_reset: u32,
    faults_pending: u32,
}

#[derive(Debug, Clone, Default)]
struct SimCore {
    control: u32,
    halted: bool,
    reset_seen: bool,
    /// R0-R15, xPSR, MSP, PSP, an unused slot, and the packed special registers
    /// (CONTROL, FAULTMASK, BASEPRI, PRIMASK) at `DCRSR` selector 20.
    regs: [u32; 21],
    fpscr: u32,
    fp: [u32; 32],
    dcrdr: u32,
    demcr: u32,
    dfsr: u32,
    locked_up: bool,
}

impl Default for SimTarget {
    fn default() -> Self {
        Self::new()
    }
}

impl SimTarget {
    /// A powered-down target with empty memory.
    pub fn new() -> Self {
        Self {
            connected: None,
            clock_hz: 1_000_000,
            reset_asserted: false,
            ctrl_stat: 0,
            select: 0,
            csw: 0,
            tar: 0,
            memory: BTreeMap::new(),
            core: SimCore::default(),
            fpb_enabled: false,
            chip: SimChip::Generic,
            config: chips::CORTEX_M4F,
            dp_selected: false,
            powered: true,
            out_of_step: false,
            sequences: Vec::new(),
            calls: Vec::new(),
            call_result: 0,
            resets: 0,
            run_mode: RunMode::CallReturn,
            unplugged: false,
            debug_closed: false,
            faults_after_reset: 0,
            faults_pending: 0,
        }
    }

    /// A simulator whose core runs freely when resumed. See [`RunMode::FreeRun`].
    pub fn free_running() -> Self {
        Self {
            run_mode: RunMode::FreeRun,
            ..Self::new()
        }
    }

    /// A powered-down target modelling `chip`, with a free-running core.
    pub fn with_chip(chip: SimChip) -> Self {
        Self {
            config: chip.core_config(),
            chip,
            ..Self::free_running()
        }
    }

    /// Makes the debug port answer `dpidr`, to test a host against other debug-port
    /// versions.
    pub fn set_dpidr(&mut self, dpidr: u32) {
        self.config.dpidr = dpidr;
    }

    /// The chip model.
    pub fn chip(&self) -> &SimChip {
        &self.chip
    }

    /// The chip model, for changing its state.
    pub fn chip_mut(&mut self) -> &mut SimChip {
        &mut self.chip
    }

    /// Reads a word of simulated memory directly, bypassing the debug port.
    pub fn peek(&self, address: u32) -> u32 {
        self.memory.get(&address).copied().unwrap_or(0)
    }

    /// Writes a word of simulated memory directly, bypassing the debug port.
    pub fn poke(&mut self, address: u32, value: u32) {
        self.memory.insert(address, value);
    }

    /// Writes bytes of simulated memory directly, bypassing the debug port.
    pub fn poke_bytes(&mut self, address: u32, data: &[u8]) {
        for (i, &byte) in data.iter().enumerate() {
            self.poke_u8(address.wrapping_add(i as u32), byte);
        }
    }

    /// Reads bytes of simulated memory directly, bypassing the debug port.
    pub fn peek_bytes(&self, address: u32, len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| {
                let at = address.wrapping_add(i as u32);
                (self.peek(at & !3) >> (8 * (at & 3))) as u8
            })
            .collect()
    }

    fn poke_u8(&mut self, address: u32, byte: u8) {
        let word = address & !3;
        let shift = 8 * (address & 3);
        let value = (self.peek(word) & !(0xFF << shift)) | (u32::from(byte) << shift);
        self.poke(word, value);
    }

    /// Reads a word as a bus master other than the debugger would see it: chip models
    /// and core registers answer, everything else is plain memory. Reading `DHCSR` clears
    /// its sticky reset flag, as a debugger read does.
    pub fn bus_read(&mut self, address: u32) -> u32 {
        self.mem_read(address & !3)
    }

    /// Writes a word as a bus master other than the debugger would, such as the
    /// firmware: chip models and core registers answer, so writing `AIRCR` with
    /// `SYSRESETREQ` resets the chip; everything else is plain memory.
    pub fn bus_write(&mut self, address: u32, value: u32) {
        self.mem_write(address & !3, value);
    }

    /// Takes the target's power away: it answers nothing, and loses everything but its
    /// flash. The probe keeps working.
    pub fn power_off(&mut self) {
        self.powered = false;
        self.ctrl_stat = 0;
        self.select = 0;
        self.csw = 0;
        self.tar = 0;
        self.core = SimCore::default();
        self.fpb_enabled = false;
        self.memory.retain(|&address, _| address < 0x2000_0000);
    }

    /// Gives the target power again: the core starts from its reset vector, and the debug
    /// port answers after a line reset.
    pub fn power_on(&mut self) {
        self.powered = true;
        self.out_of_step = true;
        self.system_reset();
        self.debug_closed = false;
        self.faults_pending = 0;
    }

    /// Makes the debug port lose track of the wire protocol, as one garbled transfer can:
    /// it answers nothing until a line reset. The target runs on.
    pub fn garble_wire(&mut self) {
        self.out_of_step = true;
    }

    /// Whether the probe holds the reset line asserted.
    pub fn reset_asserted(&self) -> bool {
        self.reset_asserted
    }

    /// Whether the probe is connected to the target's debug port.
    pub fn is_connected(&self) -> bool {
        self.connected.is_some()
    }

    /// Whether the simulated core is halted.
    pub fn is_halted(&self) -> bool {
        self.core.halted
    }

    /// Whether the debugger currently requests debug or system power in `CTRL/STAT`.
    pub fn debug_power_requested(&self) -> bool {
        self.ctrl_stat & (CTRL_CDBGPWRUPREQ | CTRL_CSYSPWRUPREQ) != 0
    }

    /// A core register by its `DCRSR` selector (0-20), bypassing the debug port.
    pub fn core_register(&self, selector: usize) -> u32 {
        self.core.regs[selector]
    }

    /// Sets a core register by its `DCRSR` selector (0-20), bypassing the debug port.
    pub fn set_core_register(&mut self, selector: usize, value: u32) {
        self.core.regs[selector] = value;
    }

    /// Simulates the running core reaching the instruction at `pc`: it halts with
    /// `DFSR.BKPT` if an enabled FPB comparator matches or memory holds a `BKPT`
    /// instruction there, and keeps running otherwise. Returns whether it halted. Does
    /// nothing to a halted core.
    pub fn execute_to(&mut self, pc: u32) -> bool {
        if self.core.halted {
            return false;
        }
        self.core.regs[15] = pc;
        let debugen = self.core.control & cortex_m::DHCSR_C_DEBUGEN != 0;
        let halfword = (self.peek(pc & !3) >> (8 * (pc & 2))) & 0xFFFF;
        let bkpt = halfword & 0xFF00 == 0xBE00;
        if debugen && (self.fpb_matches(pc) || bkpt) {
            self.enter_debug(dfsr::BKPT);
            return true;
        }
        false
    }

    /// Simulates a running core executing a `BKPT` instruction at `pc`.
    pub fn execute_bkpt(&mut self, pc: u32) {
        if self.core.halted {
            return;
        }
        self.core.regs[15] = pc;
        if self.core.control & cortex_m::DHCSR_C_DEBUGEN != 0 {
            self.enter_debug(dfsr::BKPT);
        }
    }

    fn fpb_matches(&self, pc: u32) -> bool {
        if !self.fpb_enabled {
            return false;
        }
        let info = fpb::FpbInfo::from_ctrl(self.config.fp_ctrl);
        (0..u32::from(info.code_comparators)).any(|slot| {
            let value = self.peek(fpb::FP_COMP0 + 4 * slot);
            info.decode_comparator(value) == Some(u64::from(pc))
        })
    }

    /// Simulates the running core taking fault `exception` (3 = HardFault to 6 =
    /// UsageFault) at `pc`: status bits are ORed into CFSR and HFSR, a basic frame is pushed
    /// on the main stack, LR takes `EXC_RETURN` 0xFFFF_FFF9 and PC the handler from the
    /// vector table. If the matching vector catch bit is set in DEMCR, the core then halts
    /// with `DFSR.VCATCH`.
    pub fn raise_fault(&mut self, exception: u16, pc: u32, cfsr: u32, hfsr: u32) {
        let frame = [
            self.core.regs[0],
            self.core.regs[1],
            self.core.regs[2],
            self.core.regs[3],
            self.core.regs[12],
            self.core.regs[14],
            pc,
            self.core.regs[16],
        ];
        let sp = self.core.regs[17].wrapping_sub(0x20);
        for (i, word) in frame.iter().enumerate() {
            self.poke(sp + 4 * i as u32, *word);
        }
        self.core.regs[17] = sp;
        self.core.regs[13] = sp;
        self.core.regs[14] = 0xFFFF_FFF9;
        self.core.regs[16] = (self.core.regs[16] & !0x1FF) | u32::from(exception);
        let vtor = self.peek(scs::VTOR);
        self.core.regs[15] = self.peek(vtor + 4 * u32::from(exception)) & !1;
        self.poke(scs::CFSR, self.peek(scs::CFSR) | cfsr);
        self.poke(scs::HFSR, self.peek(scs::HFSR) | hfsr);
        let catch_bit = match exception {
            3 => 1 << 10,
            4 => 1 << 4,
            5 => 1 << 8,
            6 => (1 << 5) | (1 << 6) | (1 << 7),
            _ => 0,
        };
        let debugen = self.core.control & cortex_m::DHCSR_C_DEBUGEN != 0;
        if debugen && self.core.demcr & catch_bit != 0 && !self.core.halted {
            self.enter_debug(dfsr::VCATCH);
        }
    }

    /// Simulates the core locking up, as after a fault inside the HardFault handler.
    pub fn lock_up(&mut self) {
        self.core.locked_up = true;
    }

    fn enter_debug(&mut self, reason: u32) {
        self.core.halted = true;
        self.core.control |= cortex_m::DHCSR_C_HALT;
        self.core.dfsr |= reason;
    }

    fn dp_read(&mut self, address: u8, last_ap_read: u32) -> u32 {
        match address {
            0x0 => self.config.dpidr,
            0x4 if self.select & 0xF == 2 && self.config.targetid != 0 => self.config.targetid,
            0x4 => {
                // Mirror each power-up request into its acknowledge, one bit above it.
                let acks = (self.ctrl_stat & (CTRL_CDBGPWRUPREQ | CTRL_CSYSPWRUPREQ)) << 1;
                self.ctrl_stat | acks
            }
            0xC => last_ap_read,
            _ => 0,
        }
    }

    fn dp_write(&mut self, address: u8, value: u32) {
        match address {
            0x0 => {
                let mut clear = 0;
                if value & ABORT_STKCMPCLR != 0 {
                    clear |= CTRL_STICKYCMP;
                }
                if value & ABORT_STKERRCLR != 0 {
                    clear |= CTRL_STICKYERR;
                }
                if value & ABORT_WDERRCLR != 0 {
                    clear |= CTRL_WDATAERR;
                }
                if value & ABORT_ORUNERRCLR != 0 {
                    clear |= CTRL_STICKYORUN;
                }
                self.ctrl_stat &= !clear;
            }
            0x4 => {
                let powered = CTRL_CDBGPWRUPREQ;
                if self.closes_debug() && self.ctrl_stat & powered != 0 && value & powered == 0 {
                    self.debug_closed = true;
                }
                let sticky = CTRL_STICKYERR | CTRL_STICKYCMP | CTRL_STICKYORUN | CTRL_WDATAERR;
                self.ctrl_stat = (value & !sticky) | (self.ctrl_stat & sticky);
            }
            0x8 => self.select = value,
            _ => {}
        }
    }

    /// Runs one AP access; `Err` carries the acknowledge to report.
    fn ap_access(&mut self, address: u8, access: Access) -> std::result::Result<u32, Ack> {
        if self.ctrl_stat & CTRL_STICKYERR != 0 {
            return Err(Ack::Fault);
        }
        if self.debug_closed {
            return self.fault();
        }
        if self.faults_pending > 0 {
            self.faults_pending -= 1;
            return self.fault();
        }
        let powered = CTRL_CDBGPWRUPREQ | CTRL_CSYSPWRUPREQ;
        if self.ctrl_stat & powered != powered {
            return self.fault();
        }
        let apsel = (self.select >> 24) as u8;
        let register = (self.select & 0xF0) as u8 | address;
        if apsel != self.config.core_ap {
            let idr = self.config.other_aps.iter().find(|(ap, _)| *ap == apsel);
            return Ok(match (register, access, idr) {
                (0xFC, Access::Read, Some(&(_, idr))) => idr,
                _ => 0,
            });
        }
        match (register, access) {
            (0x00, Access::Read) => Ok(self.csw),
            (0x00, Access::Write(v)) => {
                self.csw = v;
                Ok(0)
            }
            (0x04, Access::Read) => Ok(self.tar),
            (0x04, Access::Write(v)) => {
                self.tar = v;
                Ok(0)
            }
            (0x0C, access) => self.drw(access),
            (0xF8, Access::Read) => Ok(0xE00F_F003),
            (0xFC, Access::Read) => Ok(self.config.core_ap_idr),
            (_, Access::Read) => Ok(0),
            (_, Access::Write(_)) => Ok(0),
        }
    }

    fn drw(&mut self, access: Access) -> std::result::Result<u32, Ack> {
        let unit = match self.csw & 0x7 {
            0b000 => 1,
            0b001 => 2,
            0b010 => 4,
            _ => return self.fault(),
        };
        let address = self.tar;
        if !address.is_multiple_of(unit) {
            return self.fault();
        }
        let word = address & !3;
        let value = match access {
            Access::Read => self.mem_read(word),
            Access::Write(v) => {
                if unit == 4 {
                    self.mem_write(word, v);
                } else {
                    // Merge the written byte lanes into the word, as the bus would.
                    let shift = 8 * (address & 3);
                    let lanes = if unit == 1 { 0xFF } else { 0xFFFF } << shift;
                    let merged = (self.mem_read(word) & !lanes) | (v & lanes);
                    self.mem_write(word, merged);
                }
                0
            }
        };
        if (self.csw >> 4) & 0x3 == 0b01 {
            // Auto-increment only carries within a 1 KiB block, like typical MEM-APs.
            self.tar = (address & !0x3FF) | (address.wrapping_add(unit) & 0x3FF);
        }
        Ok(value)
    }

    fn fault(&mut self) -> std::result::Result<u32, Ack> {
        self.ctrl_stat |= CTRL_STICKYERR;
        Err(Ack::Fault)
    }

    fn mem_read(&mut self, address: u32) -> u32 {
        match address {
            scs::DHCSR => {
                let mut v = self.core.control | cortex_m::DHCSR_S_REGRDY;
                if self.core.halted {
                    v |= cortex_m::DHCSR_S_HALT;
                }
                if self.core.locked_up {
                    v |= cortex_m::DHCSR_S_LOCKUP;
                }
                if std::mem::take(&mut self.core.reset_seen) {
                    v |= cortex_m::DHCSR_S_RESET_ST;
                }
                v
            }
            scs::DCRDR => self.core.dcrdr,
            scs::DEMCR => self.core.demcr,
            scs::CPUID => self.config.cpuid,
            scs::AIRCR => 0xFA05_0000,
            scs::DFSR => self.core.dfsr,
            scs::MVFR0 => self.config.mvfr0,
            fpb::FP_CTRL => self.config.fp_ctrl | u32::from(self.fpb_enabled),
            crate::cortex_m::dwt::DWT_CTRL => self.config.dwt_ctrl,
            _ => match self.chip.read(address) {
                Some(value) => value,
                None => self.peek(address),
            },
        }
    }

    fn mem_write(&mut self, address: u32, value: u32) {
        match address {
            scs::DHCSR => self.write_dhcsr(value),
            scs::DCRSR => {
                let selector = (value & 0x7F) as usize;
                let write = value & cortex_m::DCRSR_REGWNR != 0;
                let slot = match selector {
                    0..=20 => Some(&mut self.core.regs[selector]),
                    0x21 => Some(&mut self.core.fpscr),
                    0x40..=0x5F => Some(&mut self.core.fp[selector - 0x40]),
                    _ => None,
                };
                if let Some(slot) = slot {
                    if write {
                        *slot = self.core.dcrdr;
                    } else {
                        self.core.dcrdr = *slot;
                    }
                }
                // Writing SP writes the stack pointer in use (MSP here, as in Handler mode).
                if write && selector == 13 {
                    self.core.regs[17] = self.core.dcrdr;
                }
                if write && selector == 17 {
                    self.core.regs[13] = self.core.dcrdr;
                }
            }
            scs::DCRDR => self.core.dcrdr = value,
            scs::DEMCR => self.core.demcr = value,
            scs::DFSR => self.core.dfsr &= !value,
            fpb::FP_CTRL => {
                if value & 0b10 != 0 {
                    self.fpb_enabled = value & 1 != 0;
                }
            }
            scs::AIRCR => {
                if value >> 16 == 0x05FA && value & cortex_m::AIRCR_SYSRESETREQ != 0 {
                    self.system_reset();
                }
            }
            _ => {
                if !self.chip.write(address, value) {
                    self.poke(address, value);
                }
            }
        }
    }

    fn write_dhcsr(&mut self, value: u32) {
        if value >> 16 != 0xA05F {
            return;
        }
        let was_halted = self.core.halted;
        self.core.control = value & 0xF;
        let debugen = value & cortex_m::DHCSR_C_DEBUGEN != 0;
        let halt = value & cortex_m::DHCSR_C_HALT != 0;
        let step = value & cortex_m::DHCSR_C_STEP != 0;
        if !debugen {
            self.core.halted = false;
        } else if halt {
            if !was_halted {
                self.core.dfsr |= dfsr::HALTED;
            }
            self.core.halted = true;
        } else if was_halted && step {
            if self.run_mode == RunMode::Execute {
                self.core.halted = false;
                let stop = self.execute(1);
                self.after_execute(stop);
                if !self.core.halted && !self.core.locked_up {
                    self.core.halted = true;
                    self.core.dfsr |= dfsr::HALTED;
                }
            } else {
                self.core.regs[15] = self.core.regs[15].wrapping_add(2);
                self.core.dfsr |= dfsr::HALTED;
            }
        } else if was_halted {
            let known = self.run_known_code();
            if known.is_none() && self.run_mode == RunMode::FreeRun {
                self.core.halted = false;
                return;
            }
            if known.is_none() && self.run_mode == RunMode::Execute {
                self.record_call();
                self.core.halted = false;
                let stop = self.execute(EXECUTE_BUDGET);
                self.after_execute(stop);
                return;
            }
            self.record_call();
            match known.unwrap_or(Outcome::Returned(self.call_result)) {
                Outcome::Returned(r0) => {
                    self.core.regs[0] = r0;
                    self.core.regs[15] = self.core.regs[14] & !1;
                    self.core.dfsr |= dfsr::BKPT;
                }
                Outcome::Hung => self.core.halted = false,
            }
        }
    }

    /// Records the registers of a call that resuming the core starts.
    fn record_call(&mut self) {
        let mut regs = [0; 16];
        regs.copy_from_slice(&self.core.regs[..16]);
        self.calls.push(SimCall {
            regs,
            xpsr: self.core.regs[16],
        });
    }

    /// Updates the core's state after the interpreter stopped.
    fn after_execute(&mut self, stop: thumb::Stop) {
        match stop {
            thumb::Stop::Breakpoint => self.enter_debug(dfsr::BKPT),
            thumb::Stop::Fault { pc, cfsr } => {
                self.raise_fault(3, pc, cfsr, HFSR_FORCED);
                if !self.core.halted {
                    // The simulator does not run fault handlers.
                    self.core.locked_up = true;
                }
            }
            thumb::Stop::Budget => {}
        }
    }

    /// Runs the code at PC natively if the simulator knows it: an entry point of the
    /// flash copy routine, or a boot ROM function of the chip model.
    fn run_known_code(&mut self) -> Option<Outcome> {
        let pc = self.core.regs[15] & !1;
        let args = [
            self.core.regs[0],
            self.core.regs[1],
            self.core.regs[2],
            self.core.regs[3],
        ];
        for (offset, wait) in [
            (stub::COPY_WAIT_SET, Wait::Bit0Set),
            (stub::COPY_WAIT_CLEAR16, Wait::Bit16Clear),
        ] {
            let base = pc.wrapping_sub(offset);
            let loaded = (0..stub::CODE.len() as u32)
                .all(|i| self.peek(base.wrapping_add(4 * i)) == stub::CODE[i as usize]);
            if loaded {
                return Some(self.copy_words(args, wait));
            }
        }
        self.chip
            .call(pc, args, &self.memory)
            .map(Outcome::Returned)
    }

    /// What the flash copy routine does with `[destination, source, bytes, status]`.
    fn copy_words(&mut self, args: [u32; 4], wait: Wait) -> Outcome {
        let [mut dst, mut src, mut len, status] = args;
        if len % 4 != 0 {
            // The routine would count down past zero and copy until it faulted.
            return Outcome::Hung;
        }
        loop {
            let value = self.mem_read(status);
            let ready = match wait {
                Wait::Bit0Set => value & 1 != 0,
                Wait::Bit16Clear => value & (1 << 16) == 0,
            };
            if !ready {
                return Outcome::Hung;
            }
            if len == 0 {
                return Outcome::Returned(0);
            }
            let word = self.mem_read(src);
            self.mem_write(dst, word);
            dst = dst.wrapping_add(4);
            src = src.wrapping_add(4);
            len -= 4;
        }
    }

    /// Fails the way a real probe's transport does while the probe is unplugged.
    fn plugged_in(&self) -> Result<()> {
        if self.unplugged {
            return Err(Error::Transport("the simulated probe is unplugged".into()));
        }
        Ok(())
    }

    /// Whether the chip closes debug access on a reset or a debug power-down.
    fn closes_debug(&self) -> bool {
        matches!(self.chip, SimChip::Stm32N6)
    }

    fn system_reset(&mut self) {
        self.resets += 1;
        self.faults_pending = self.faults_after_reset;
        if self.closes_debug() {
            self.debug_closed = true;
        }
        self.chip.reset();
        self.core.regs = [0; 21];
        self.core.regs[13] = self.peek(0x0);
        self.core.regs[17] = self.peek(0x0);
        self.core.regs[15] = self.peek(0x4) & !1;
        self.core.regs[16] = 1 << 24;
        self.core.reset_seen = true;
        let debugen = self.core.control & cortex_m::DHCSR_C_DEBUGEN != 0;
        self.core.locked_up = false;
        self.core.halted = debugen && self.core.demcr & cortex_m::DEMCR_VC_CORERESET != 0;
        if self.core.halted {
            self.core.dfsr |= dfsr::VCATCH;
            self.core.control |= cortex_m::DHCSR_C_HALT;
        } else {
            self.core.control &= !cortex_m::DHCSR_C_HALT;
        }
    }
}

impl Probe for SimTarget {
    fn info(&mut self) -> Result<ProbeInfo> {
        self.plugged_in()?;
        Ok(ProbeInfo {
            firmware: FirmwareVersion {
                major: 0,
                minor: 1,
                patch: 0,
            },
            capabilities: Capabilities::SWD | Capabilities::VOLTAGE_SENSE,
            max_frame_len: 256,
        })
    }

    fn set_clock(&mut self, hz: u32) -> Result<u32> {
        self.plugged_in()?;
        self.clock_hz = hz.clamp(1_000, 50_000_000);
        Ok(self.clock_hz)
    }

    fn connect(&mut self, wire: Wire) -> Result<()> {
        self.plugged_in()?;
        match wire {
            Wire::Swd => {
                self.connected = Some(wire);
                Ok(())
            }
            Wire::Jtag => Err(Error::ProbeStatus(Status::Unsupported)),
        }
    }

    fn disconnect(&mut self) -> Result<()> {
        self.plugged_in()?;
        self.connected = None;
        Ok(())
    }

    fn swj_sequence(&mut self, bit_count: u16, bits: &[u8]) -> Result<()> {
        self.plugged_in()?;
        if self.connected.is_none() {
            return Err(Error::ProbeStatus(Status::NotConnected));
        }
        let line_reset = bit_count >= 50
            && (0..usize::from(bit_count))
                .all(|i| bits.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 == 1));
        if line_reset {
            self.dp_selected = false;
            self.out_of_step = false;
        }
        self.sequences.push((bit_count, bits.to_vec()));
        Ok(())
    }

    fn transfer(&mut self, ops: &[TransferOp], reads: &mut Vec<u32>) -> Result<()> {
        self.plugged_in()?;
        if self.connected.is_none() {
            return Err(Error::ProbeStatus(Status::NotConnected));
        }
        if !self.powered || self.out_of_step {
            return Err(Error::Ack {
                ack: Ack::NoResponse,
                completed: 0,
                requested: ops.len(),
            });
        }
        let mut last_ap_read = 0;
        for (i, op) in ops.iter().enumerate() {
            if let Some(targetsel) = self.config.targetsel.filter(|_| !self.dp_selected) {
                // A deselected multi-drop port only listens for its TARGETSEL, and never
                // drives an acknowledge.
                if (op.port, op.address, op.access) == (Port::Dp, 0xC, Access::Write(targetsel)) {
                    self.dp_selected = true;
                }
                return Err(Error::Ack {
                    ack: Ack::NoResponse,
                    completed: i,
                    requested: ops.len(),
                });
            }
            let value = match (op.port, op.access) {
                (Port::Dp, Access::Read) => Ok(self.dp_read(op.address, last_ap_read)),
                (Port::Dp, Access::Write(v)) => {
                    self.dp_write(op.address, v);
                    Ok(0)
                }
                (Port::Ap, access) => self.ap_access(op.address, access),
            };
            match value {
                Ok(v) => {
                    if op.is_read() {
                        if op.port == Port::Ap {
                            last_ap_read = v;
                        }
                        reads.push(v);
                    }
                }
                Err(ack) => {
                    return Err(Error::Ack {
                        ack,
                        completed: i,
                        requested: ops.len(),
                    });
                }
            }
        }
        Ok(())
    }

    fn set_reset(&mut self, asserted: bool) -> Result<()> {
        self.plugged_in()?;
        if self.reset_asserted && !asserted {
            self.system_reset();
        }
        self.reset_asserted = asserted;
        Ok(())
    }

    fn target_voltage(&mut self) -> Result<u16> {
        self.plugged_in()?;
        Ok(3300)
    }
}

/// A [`SimTarget`] shared between a probe and a test.
///
/// The probe side implements [`Probe`] by locking the simulator for each call, so a test
/// holding another clone can change target memory between two transfer batches, the way
/// running firmware would.
#[derive(Clone, Debug, Default)]
pub struct SharedSim(Arc<Mutex<SimTarget>>);

impl SharedSim {
    /// Shares `sim`.
    pub fn new(sim: SimTarget) -> Self {
        Self(Arc::new(Mutex::new(sim)))
    }

    /// Locks the simulator.
    pub fn lock(&self) -> MutexGuard<'_, SimTarget> {
        // A test that panicked while holding the lock leaves the simulator usable.
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Probe for SharedSim {
    fn info(&mut self) -> Result<ProbeInfo> {
        self.lock().info()
    }
    fn set_clock(&mut self, hz: u32) -> Result<u32> {
        self.lock().set_clock(hz)
    }
    fn connect(&mut self, wire: Wire) -> Result<()> {
        self.lock().connect(wire)
    }
    fn disconnect(&mut self) -> Result<()> {
        self.lock().disconnect()
    }
    fn swj_sequence(&mut self, bit_count: u16, bits: &[u8]) -> Result<()> {
        self.lock().swj_sequence(bit_count, bits)
    }
    fn transfer(&mut self, ops: &[TransferOp], reads: &mut Vec<u32>) -> Result<()> {
        self.lock().transfer(ops, reads)
    }
    fn set_reset(&mut self, asserted: bool) -> Result<()> {
        self.lock().set_reset(asserted)
    }
    fn target_voltage(&mut self) -> Result<u16> {
        self.lock().target_voltage()
    }
    fn details(&mut self) -> crate::probe::ProbeDetails {
        self.lock().details()
    }
}

/// A [`Transport`] that serves each request frame with an inner [`Probe`], the way probe
/// firmware would.
#[derive(Debug)]
pub struct FrameLoopback<P> {
    probe: P,
    exchanges: usize,
}

impl<P: Probe> FrameLoopback<P> {
    /// Wraps a probe.
    pub fn new(probe: P) -> Self {
        Self {
            probe,
            exchanges: 0,
        }
    }

    /// The inner probe.
    pub fn probe(&mut self) -> &mut P {
        &mut self.probe
    }

    /// Number of frames exchanged so far.
    pub fn exchanges(&self) -> usize {
        self.exchanges
    }

    fn serve(&mut self, request: Request<'_>) -> Response<'static> {
        let status = |e: Error| match e {
            Error::ProbeStatus(status) => status,
            _ => Status::Internal,
        };
        let result = match request {
            Request::Info => self.probe.info().map(Response::Info),
            Request::SetClock { hz } => self.probe.set_clock(hz).map(|hz| Response::Clock { hz }),
            Request::Connect { wire } => self.probe.connect(wire).map(|()| Response::Done),
            Request::Disconnect => self.probe.disconnect().map(|()| Response::Done),
            Request::SwjSequence { bit_count, bits } => self
                .probe
                .swj_sequence(bit_count, bits)
                .map(|()| Response::Done),
            Request::SetReset { asserted } => {
                self.probe.set_reset(asserted).map(|()| Response::Done)
            }
            Request::ReadVoltage => self
                .probe
                .target_voltage()
                .map(|millivolts| Response::Voltage { millivolts }),
            // Transfers are answered by the caller, which owns the read buffer.
            Request::Transfer(_) => unreachable!("transfers are served by exchange"),
        };
        result.unwrap_or_else(|e| Response::Failed(status(e)))
    }
}

impl<P: Probe> Transport for FrameLoopback<P> {
    fn exchange(&mut self, request: &[u8], response: &mut [u8]) -> Result<usize> {
        self.exchanges += 1;
        let (tag, request) = match Request::decode(request) {
            Ok(decoded) => decoded,
            Err(_) => {
                let n = Response::Failed(Status::Malformed).encode(Command::Info, 0, response)?;
                return Ok(n);
            }
        };
        let command = request.command();
        let mut reads = Vec::new();
        let answer = match request {
            Request::Transfer(ops) => {
                let ops: Vec<TransferOp> = ops.iter().collect();
                let (completed, ack) = match self.probe.transfer(&ops, &mut reads) {
                    Ok(()) => (ops.len(), Ack::Ok),
                    Err(Error::Ack { ack, completed, .. }) => (completed, ack),
                    Err(Error::ProbeStatus(status)) => {
                        let n = Response::Failed(status).encode(command, tag, response)?;
                        return Ok(n);
                    }
                    Err(_) => {
                        let n =
                            Response::Failed(Status::Internal).encode(command, tag, response)?;
                        return Ok(n);
                    }
                };
                let completed =
                    u16::try_from(completed).map_err(|_| dseg_proto::Error::PayloadTooLong)?;
                Response::Transfer(TransferResult {
                    completed,
                    ack,
                    reads: ReadValues::List(&reads),
                })
            }
            other => self.serve(other),
        };
        Ok(answer.encode(command, tag, response)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected() -> SimTarget {
        let mut sim = SimTarget::new();
        sim.connect(Wire::Swd).unwrap();
        sim
    }

    #[test]
    fn power_up_requests_are_acknowledged() {
        let mut sim = connected();
        let mut reads = Vec::new();
        sim.transfer(
            &[
                TransferOp::dp_write(0x4, CTRL_CDBGPWRUPREQ | CTRL_CSYSPWRUPREQ),
                TransferOp::dp_read(0x4),
            ],
            &mut reads,
        )
        .unwrap();
        assert_eq!(reads, [0xF000_0000]);
    }

    #[test]
    fn ap_access_before_power_up_faults_until_aborted() {
        let mut sim = connected();
        let err = sim
            .transfer(&[TransferOp::ap_read(0xC)], &mut Vec::new())
            .unwrap_err();
        assert!(matches!(
            err,
            Error::Ack {
                ack: Ack::Fault,
                completed: 0,
                ..
            }
        ));
        let ops = [
            TransferOp::dp_write(0x4, CTRL_CDBGPWRUPREQ | CTRL_CSYSPWRUPREQ),
            TransferOp::ap_read(0x0),
        ];
        assert!(
            sim.transfer(&ops, &mut Vec::new()).is_err(),
            "sticky error must persist"
        );
        sim.transfer(
            &[TransferOp::dp_write(0x0, ABORT_STKERRCLR)],
            &mut Vec::new(),
        )
        .unwrap();
        sim.transfer(&ops, &mut Vec::new()).unwrap();
    }

    #[test]
    fn tar_auto_increment_wraps_within_1kib() {
        let mut sim = connected();
        let ops = [
            TransferOp::dp_write(0x4, CTRL_CDBGPWRUPREQ | CTRL_CSYSPWRUPREQ),
            TransferOp::ap_write(0x0, 0x12),
            TransferOp::ap_write(0x4, 0x2000_03FC),
            TransferOp::ap_write(0xC, 1),
            TransferOp::ap_write(0xC, 2),
        ];
        sim.transfer(&ops, &mut Vec::new()).unwrap();
        assert_eq!(sim.peek(0x2000_03FC), 1);
        assert_eq!(sim.peek(0x2000_0000), 2);
        assert_eq!(sim.peek(0x2000_0400), 0);
    }
}
