//! A simulated RISC-V Debug Module, its harts and a JTAG DTM in front of it, for tests of
//! [`crate::riscv`].
//!
//! [`SimDebugModule`] follows the RISC-V Debug Specification 1.0 where host code is easy
//! to get wrong, and is deliberately simple elsewhere:
//!
//! - `dmactive` gates the module, `hartsel` is WARL with 10 bits, and selecting a hart
//!   that does not exist shows in `dmstatus.anynonexistent`.
//! - Harts do not execute code while running. A halt request halts them with
//!   `dcsr.cause` 3; resuming with `dcsr.step` set advances `dpc` by 4 and halts again
//!   with cause 4. [`SimDebugModule::hit`] halts a running hart at an address with a
//!   cause the test picks, as a trigger or `ebreak` would.
//! - `ndmreset` holds every hart unavailable until it is cleared; then they restart at
//!   their reset vector with `havereset` set, halting with cause 5 where
//!   `setresethaltreq` asked for it, or with cause 3 where a halt request is held.
//!   [`SimDebugModule::reset_harts`] resets them without the debugger, as a watchdog
//!   would, and [`SimDebugModule::power_down`] makes one unavailable.
//! - Abstract commands: Access Register for GPRs (and CSRs, unless a hart is built
//!   [`without_abstract_csr`](SimHart::without_abstract_csr), as Hazard3 is), 32 or 64
//!   bits as the hart allows, with `postexec`. Writing `command` while `cmderr` is set is
//!   ignored, as the spec requires. No other command type is supported. A command
//!   finishes at once, or after [`SimDebugModule::with_command_time`]; until then,
//!   touching `data`, `progbuf`, `command` or `abstractcs` sets `cmderr` to busy, and a
//!   failure of the command itself then goes unreported.
//! - The program buffer runs loads, stores, `addi`, CSR instructions, fences and
//!   `ebreak`; anything else, or an access to unmapped memory, is an exception.
//! - System Bus Access with 32-bit addresses and 8-, 16- and 32-bit accesses, with
//!   `sbreadonaddr`, `sbreadondata`, `sbautoincrement` and `sberror`.
//! - Triggers of type 2 (`mcontrol`), with `tselect`, `tdata1`, `tdata2` and `tinfo`.
//!
//! [`SimDtm`] puts the module behind a JTAG DTM for a [`SimChain`](super::jtag::SimChain).
//! Each DMI operation takes effect when it is scanned in, but counts as finished only
//! after [`SimDtm::with_required_idle`] Run-Test/Idle cycles; a DMI scan that arrives
//! sooner answers busy and sets the sticky busy status, as on hardware.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use super::jtag::SimTap;
use crate::riscv::dmi::{Dmi, DmiOp, Dtmcs, instruction};
use crate::riscv::regs::{abstractcs, csr, dcsr, dm, dmcontrol, dmstatus, inst, sbcs, trigger};
use crate::{Error, Result};

/// `cmderr` for touching a register of an abstract command while it runs.
const CMDERR_BUSY: u8 = 1;

/// One simulated hart.
#[derive(Clone, Debug)]
pub struct SimHart {
    xlen: u8,
    /// `x0` to `x31`. `x0` always reads 0.
    pub gprs: [u64; 32],
    /// Control and status registers by number. `dcsr` and `dpc` are among them.
    pub csrs: BTreeMap<u16, u64>,
    /// Where the hart is while running, and where it restarts after reset.
    pub pc: u64,
    reset_vector: u64,
    halted: bool,
    powered: bool,
    resume_ack: bool,
    have_reset: bool,
    reset_halt_req: bool,
    abstract_csr: bool,
    has_fence_i: bool,
    code_is_stale: bool,
    triggers: Vec<(u64, u64)>,
}

impl SimHart {
    fn new(xlen: u8) -> Self {
        let misa_mxl: u64 = if xlen == 64 { 2 << 62 } else { 1 << 30 };
        // I, M, A, C, U.
        let misa = misa_mxl | (1 << 8) | (1 << 12) | 1 | (1 << 2) | (1 << 20);
        let csrs = BTreeMap::from([
            (csr::MSTATUS, 0),
            (csr::MISA, misa),
            (0x305, 0),
            (0x341, 0),
            (0x342, 0),
            (csr::DCSR, (4 << 28) | 3),
            (csr::DPC, 0),
            (csr::DSCRATCH0, 0),
            (csr::DSCRATCH1, 0),
            (csr::MHARTID, 0),
        ]);
        Self {
            xlen,
            gprs: [0; 32],
            csrs,
            pc: 0x8000_0000,
            reset_vector: 0x8000_0000,
            halted: false,
            powered: true,
            resume_ack: false,
            have_reset: false,
            reset_halt_req: false,
            abstract_csr: true,
            has_fence_i: true,
            code_is_stale: false,
            triggers: Vec::new(),
        }
        .with_triggers(4)
    }

    /// A 32-bit hart (RV32) with four triggers, running from 0x8000_0000.
    pub fn rv32() -> Self {
        Self::new(32)
    }

    /// A 64-bit hart (RV64) with four triggers, running from 0x8000_0000.
    pub fn rv64() -> Self {
        Self::new(64)
    }

    /// Gives the hart `count` triggers.
    pub fn with_triggers(mut self, count: usize) -> Self {
        let disabled = self.disabled_trigger();
        self.triggers = vec![(disabled, 0); count];
        self
    }

    /// Makes abstract commands reach only the GPRs, so that CSRs need the program buffer.
    pub fn without_abstract_csr(mut self) -> Self {
        self.abstract_csr = false;
        self
    }

    /// Leaves out the `Zifencei` extension: `fence.i` raises an exception.
    pub fn without_fence_i(mut self) -> Self {
        self.has_fence_i = false;
        self
    }

    /// Whether memory was written since the hart last ran `fence.i`, so that its
    /// instruction cache may hold code that memory no longer does.
    pub fn code_is_stale(&self) -> bool {
        self.code_is_stale
    }

    /// Starts at `address` after reset, and now.
    pub fn with_reset_vector(mut self, address: u64) -> Self {
        self.reset_vector = address;
        self.pc = address;
        self
    }

    /// Whether the hart is halted.
    pub fn halted(&self) -> bool {
        self.halted
    }

    /// The hart's register width.
    pub fn xlen(&self) -> u8 {
        self.xlen
    }

    /// The trigger `slot` as (`tdata1`, `tdata2`).
    pub fn trigger(&self, slot: usize) -> (u64, u64) {
        self.triggers[slot]
    }

    fn mask(&self) -> u64 {
        if self.xlen == 64 {
            u64::MAX
        } else {
            u64::from(u32::MAX)
        }
    }

    fn disabled_trigger(&self) -> u64 {
        trigger::header(trigger::TYPE_MCONTROL, self.xlen) & !(1 << (self.xlen - 5))
    }

    fn halt(&mut self, cause: u8) {
        self.halted = true;
        self.csrs.insert(csr::DPC, self.pc);
        let dcsr = self.csrs[&csr::DCSR];
        self.csrs
            .insert(csr::DCSR, (dcsr & !(0x7 << 6)) | (u64::from(cause) << 6));
    }

    fn resume(&mut self) {
        self.resume_ack = true;
        let dpc = self.csrs[&csr::DPC];
        if self.csrs[&csr::DCSR] & dcsr::STEP != 0 {
            self.pc = dpc.wrapping_add(4) & self.mask();
            self.halt(4);
        } else {
            self.pc = dpc;
            self.halted = false;
        }
    }

    fn reset(&mut self) {
        self.gprs = [0; 32];
        self.pc = self.reset_vector;
        self.csrs.insert(csr::DCSR, (4 << 28) | 3);
        let disabled = self.disabled_trigger();
        self.triggers.fill((disabled, 0));
        self.csrs.remove(&csr::TSELECT);
        self.code_is_stale = false;
        self.have_reset = true;
        self.halted = false;
    }

    fn read_csr(&self, number: u16) -> Option<u64> {
        let tselect = self.csrs.get(&csr::TSELECT).copied().unwrap_or(0) as usize;
        match number {
            csr::TSELECT if !self.triggers.is_empty() => Some(tselect as u64),
            csr::TDATA1 if !self.triggers.is_empty() => {
                Some(self.triggers.get(tselect).map_or(0, |t| t.0))
            }
            csr::TDATA2 if !self.triggers.is_empty() => {
                Some(self.triggers.get(tselect).map_or(0, |t| t.1))
            }
            csr::TINFO if !self.triggers.is_empty() => Some(if tselect < self.triggers.len() {
                1 << 2
            } else {
                1
            }),
            csr::TSELECT | csr::TDATA1 | csr::TDATA2 | csr::TINFO => None,
            _ => self.csrs.get(&number).copied(),
        }
    }

    fn write_csr(&mut self, number: u16, value: u64) -> Option<()> {
        let value = value & self.mask();
        let tselect = self.csrs.get(&csr::TSELECT).copied().unwrap_or(0) as usize;
        match number {
            csr::TSELECT if !self.triggers.is_empty() => {
                // WARL: an index past the last trigger is not kept.
                if (value as usize) < self.triggers.len() {
                    self.csrs.insert(csr::TSELECT, value);
                }
            }
            csr::TDATA1 if !self.triggers.is_empty() => {
                let disabled = self.disabled_trigger();
                let xlen = self.xlen;
                if let Some(t) = self.triggers.get_mut(tselect) {
                    match trigger::type_of(value, xlen) {
                        0 => t.0 = disabled,
                        trigger::TYPE_MCONTROL => t.0 = value,
                        _ => {}
                    }
                }
            }
            csr::TDATA2 if !self.triggers.is_empty() => {
                if let Some(t) = self.triggers.get_mut(tselect) {
                    t.1 = value;
                }
            }
            csr::TSELECT | csr::TDATA1 | csr::TDATA2 | csr::TINFO => return None,
            csr::MISA | csr::MHARTID => {}
            csr::DCSR => {
                let writable =
                    dcsr::EBREAKM | dcsr::EBREAKS | dcsr::EBREAKU | dcsr::STEPIE | dcsr::STEP | 0x3;
                let old = self.csrs[&csr::DCSR];
                self.csrs
                    .insert(csr::DCSR, (old & !writable) | (value & writable));
            }
            _ => {
                let slot = self.csrs.get_mut(&number)?;
                *slot = value;
            }
        }
        Some(())
    }
}

/// System Bus Access state.
#[derive(Clone, Debug, Default)]
struct SystemBus {
    control: u32,
    address: u64,
    data: [u32; 2],
    error: u8,
    /// An access is still in progress, and how many more DMI operations find it so.
    busy: Option<usize>,
    busy_error: bool,
    /// Accesses carried out so far.
    accesses: usize,
}

/// A simulated RISC-V Debug Module with its harts and memory. See the
/// [module docs](self).
#[derive(Clone, Debug)]
pub struct SimDebugModule {
    harts: Vec<SimHart>,
    memory: Vec<(u64, Vec<u8>)>,
    version: u8,
    active: bool,
    hartsel: u32,
    in_reset: bool,
    /// The chip's reset line is held asserted.
    reset_line: bool,
    /// The level the chip's TDO reads at while it has no power.
    unpowered: Option<bool>,
    data: [u32; 12],
    datacount: usize,
    progbuf: [u32; 16],
    progbuf_size: usize,
    impebreak: bool,
    cmderr: u8,
    system_bus: Option<SystemBus>,
    has_reset_halt_req: bool,
    commands: usize,
    command_time: usize,
    bus_time: usize,
    /// The command being carried out, and how many more DMI operations find it running.
    running: Option<(u32, usize)>,
}

impl SimDebugModule {
    /// A debug spec 1.0 module with `harts`, 64 KiB of RAM at 0x8000_0000, System Bus
    /// Access, two `data` registers and a two-word program buffer without implicit
    /// `ebreak`.
    pub fn new(harts: Vec<SimHart>) -> Self {
        let mut harts = harts;
        for (i, hart) in harts.iter_mut().enumerate() {
            hart.csrs.insert(csr::MHARTID, i as u64);
        }
        Self {
            harts,
            memory: vec![(0x8000_0000, vec![0; 0x1_0000])],
            version: 3,
            active: false,
            hartsel: 0,
            in_reset: false,
            reset_line: false,
            unpowered: None,
            data: [0; 12],
            datacount: 2,
            progbuf: [0; 16],
            progbuf_size: 2,
            impebreak: false,
            cmderr: 0,
            system_bus: Some(SystemBus::default()),
            has_reset_halt_req: true,
            commands: 0,
            command_time: 0,
            bus_time: 0,
            running: None,
        }
    }

    /// Adds `len` bytes of RAM at `base`.
    pub fn with_memory(mut self, base: u64, len: usize) -> Self {
        self.memory.push((base, vec![0; len]));
        self
    }

    /// Removes System Bus Access, so that memory is reached only through the program
    /// buffer.
    pub fn without_system_bus(mut self) -> Self {
        self.system_bus = None;
        self
    }

    /// Gives the program buffer `size` words, with an implicit `ebreak` after them or not.
    pub fn with_progbuf(mut self, size: usize, impebreak: bool) -> Self {
        self.progbuf_size = size.min(16);
        self.impebreak = impebreak;
        self
    }

    /// Reports `version` in `dmstatus`: 2 for debug spec 0.13, 3 for 1.0.
    pub fn with_version(mut self, version: u8) -> Self {
        self.version = version;
        self
    }

    /// Leaves out `setresethaltreq`.
    pub fn without_reset_halt_request(mut self) -> Self {
        self.has_reset_halt_req = false;
        self
    }

    /// Makes each abstract command still be running for the next `operations` DMI
    /// operations after the one that starts it.
    pub fn with_command_time(mut self, operations: usize) -> Self {
        self.command_time = operations;
        self
    }

    /// Makes each system bus access still be in progress for the next `operations` DMI
    /// operations after the one that starts it.
    pub fn with_bus_time(mut self, operations: usize) -> Self {
        self.bus_time = operations;
        self
    }

    /// System bus accesses carried out so far.
    pub fn bus_accesses(&self) -> usize {
        self.system_bus.as_ref().map_or(0, |b| b.accesses)
    }

    /// Hart `index`.
    pub fn hart(&self, index: usize) -> &SimHart {
        &self.harts[index]
    }

    /// Hart `index`, to change.
    pub fn hart_mut(&mut self, index: usize) -> &mut SimHart {
        &mut self.harts[index]
    }

    /// Abstract commands carried out so far.
    pub fn commands(&self) -> usize {
        self.commands
    }

    /// Halts running hart `index` at `address` with `dcsr.cause` `cause`, as a trigger
    /// (2) or `ebreak` (1) would.
    pub fn hit(&mut self, index: usize, address: u64, cause: u8) {
        let hart = &mut self.harts[index];
        if hart.powered && !hart.halted {
            hart.pc = address;
            hart.halt(cause);
        }
    }

    /// Resets every hart that has power, as a watchdog or a reset button would: nothing
    /// the debugger asked for, and noticed only by `havereset`.
    pub fn reset_harts(&mut self) {
        for hart in self.harts.iter_mut().filter(|h| h.powered) {
            hart.reset();
            if hart.reset_halt_req {
                hart.halt(5);
            }
        }
    }

    /// Asserts or releases the chip's reset line. The harts are unavailable while it is
    /// asserted, and start at their reset vectors when it is released.
    pub fn set_reset_line(&mut self, asserted: bool) {
        if self.reset_line && !asserted {
            self.reset_harts();
        }
        self.reset_line = asserted;
    }

    /// Whether the chip's reset line is asserted.
    pub fn reset_line(&self) -> bool {
        self.reset_line
    }

    /// Takes the power from the whole chip: memory, harts and the module lose their state,
    /// and TDO reads at `tdo`, high where the board pulls it up.
    pub fn power_off_chip(&mut self, tdo: bool) {
        self.unpowered = Some(tdo);
        self.write_dmcontrol(0);
        for (_, bytes) in &mut self.memory {
            bytes.fill(0);
        }
    }

    /// Gives the chip its power again: the harts start from their reset vectors and the
    /// module is inactive.
    pub fn power_on_chip(&mut self) {
        self.unpowered = None;
        self.reset_harts();
    }

    /// Takes the power from hart `index`, which makes it unavailable.
    pub fn power_down(&mut self, index: usize) {
        self.harts[index].powered = false;
        self.harts[index].halted = false;
    }

    /// Gives hart `index` power: it starts at its reset vector, as after a reset.
    pub fn power_up(&mut self, index: usize) {
        self.harts[index].powered = true;
        self.harts[index].reset();
    }

    /// Reads `len` bytes of memory, or `None` if any of them is unmapped.
    pub fn read_memory(&self, address: u64, len: usize) -> Option<Vec<u8>> {
        self.memory.iter().find_map(|(base, bytes)| {
            let start = address.checked_sub(*base)? as usize;
            bytes
                .get(start..start.checked_add(len)?)
                .map(<[u8]>::to_vec)
        })
    }

    /// Writes bytes to memory; returns false, writing nothing, if any are unmapped.
    pub fn write_memory(&mut self, address: u64, data: &[u8]) -> bool {
        for (base, bytes) in &mut self.memory {
            let Some(start) = address.checked_sub(*base) else {
                continue;
            };
            let start = start as usize;
            if let Some(slot) = bytes.get_mut(start..start + data.len()) {
                slot.copy_from_slice(data);
                for hart in &mut self.harts {
                    hart.code_is_stale = true;
                }
                return true;
            }
        }
        false
    }

    fn selected(&self) -> Option<usize> {
        let index = self.hartsel as usize;
        (index < self.harts.len()).then_some(index)
    }

    /// Counts a DMI operation towards the running abstract command, finishing it when its
    /// time is up, and returns whether it is still running.
    fn command_running(&mut self) -> bool {
        match self.running.take() {
            Some((command, 0)) => {
                self.finish(command);
                false
            }
            Some((command, left)) => {
                self.running = Some((command, left - 1));
                true
            }
            None => false,
        }
    }

    /// Counts a DMI operation towards the system bus access in progress, and returns
    /// whether it still is.
    fn bus_busy(&mut self) -> bool {
        let Some(bus) = &mut self.system_bus else {
            return false;
        };
        bus.busy = match bus.busy {
            None | Some(0) => None,
            Some(left) => Some(left - 1),
        };
        bus.busy.is_some()
    }

    /// Whether `address` is a register that a debugger must leave alone while an abstract
    /// command runs. (Reading `abstractcs` is fine.)
    fn belongs_to_command(&self, address: u32) -> bool {
        (dm::DATA0..dm::DATA0 + self.datacount as u32).contains(&address)
            || (dm::PROGBUF0..dm::PROGBUF0 + self.progbuf_size as u32).contains(&address)
    }

    /// Sets `cmderr`, unless an earlier error is still there.
    fn command_error(&mut self, cmderr: u8) {
        if self.cmderr == 0 {
            self.cmderr = cmderr;
        }
    }

    /// Reads a Debug Module register; `None` for a failed DMI operation.
    pub fn dmi_read(&mut self, address: u32) -> Option<u32> {
        let busy = self.command_running();
        let bus_busy = self.bus_busy();
        if !self.active && address != dm::DMCONTROL {
            return Some(0);
        }
        if busy && self.belongs_to_command(address) {
            self.command_error(CMDERR_BUSY);
        }
        let value = match address {
            dm::DMCONTROL => {
                u32::from(self.active)
                    | dmcontrol::hartsel(self.hartsel)
                    | if self.in_reset {
                        dmcontrol::NDMRESET
                    } else {
                        0
                    }
            }
            dm::DMSTATUS => self.dmstatus(),
            dm::ABSTRACTCS => {
                ((self.progbuf_size as u32) << 24)
                    | if busy { abstractcs::BUSY } else { 0 }
                    | (u32::from(self.cmderr) << 8)
                    | self.datacount as u32
            }
            a if (dm::DATA0..dm::DATA0 + self.datacount as u32).contains(&a) => {
                self.data[(a - dm::DATA0) as usize]
            }
            a if (dm::PROGBUF0..dm::PROGBUF0 + self.progbuf_size as u32).contains(&a) => {
                self.progbuf[(a - dm::PROGBUF0) as usize]
            }
            dm::SBCS => match &self.system_bus {
                Some(bus) => {
                    (1 << 29)
                        | bus.control
                        | if bus.busy_error { sbcs::SBBUSYERROR } else { 0 }
                        | if bus_busy { sbcs::SBBUSY } else { 0 }
                        | (u32::from(bus.error) << 12)
                        | (32 << 5)
                        | 0b111
                }
                None => 0,
            },
            dm::SBADDRESS0 => self.system_bus.as_ref().map_or(0, |b| b.address as u32),
            dm::SBDATA0 if bus_busy => {
                if let Some(bus) = &mut self.system_bus {
                    bus.busy_error = true;
                }
                0
            }
            dm::SBDATA0 => {
                let value = self.system_bus.as_ref().map_or(0, |b| b.data[0]);
                if self
                    .system_bus
                    .as_ref()
                    .is_some_and(|b| b.control & sbcs::SBREADONDATA != 0)
                {
                    self.bus_access(false);
                }
                value
            }
            dm::HALTSUM0 => self
                .harts
                .iter()
                .enumerate()
                .take(32)
                .filter(|(_, h)| h.halted)
                .fold(0, |acc, (i, _)| acc | 1 << i),
            _ => 0,
        };
        Some(value)
    }

    /// Writes a Debug Module register; `false` for a failed DMI operation.
    pub fn dmi_write(&mut self, address: u32, value: u32) -> bool {
        let busy = self.command_running();
        let bus_busy = self.bus_busy();
        if address == dm::DMCONTROL {
            self.write_dmcontrol(value);
            return true;
        }
        if !self.active {
            return true;
        }
        if busy
            && (self.belongs_to_command(address) || matches!(address, dm::COMMAND | dm::ABSTRACTCS))
        {
            self.command_error(CMDERR_BUSY);
            return true;
        }
        if bus_busy && matches!(address, dm::SBCS | dm::SBADDRESS0 | dm::SBDATA0) {
            if let Some(bus) = &mut self.system_bus {
                if address == dm::SBCS {
                    // The debug spec leaves this undefined: a debugger must not do it.
                    bus.error = 7;
                } else {
                    bus.busy_error = true;
                }
            }
            return true;
        }
        match address {
            dm::ABSTRACTCS => self.cmderr &= !((value >> 8) & 0x7) as u8,
            dm::COMMAND => {
                if self.cmderr == 0 {
                    self.execute(value);
                }
            }
            a if (dm::DATA0..dm::DATA0 + self.datacount as u32).contains(&a) => {
                self.data[(a - dm::DATA0) as usize] = value;
            }
            a if (dm::PROGBUF0..dm::PROGBUF0 + self.progbuf_size as u32).contains(&a) => {
                self.progbuf[(a - dm::PROGBUF0) as usize] = value;
            }
            dm::SBCS => {
                if let Some(bus) = &mut self.system_bus {
                    let config = sbcs::SBREADONADDR
                        | (0x7 << 17)
                        | sbcs::SBAUTOINCREMENT
                        | sbcs::SBREADONDATA;
                    bus.control = value & config;
                    bus.error &= !((value >> 12) & 0x7) as u8;
                    bus.busy_error &= value & sbcs::SBBUSYERROR == 0;
                }
            }
            dm::SBADDRESS0 => {
                if let Some(bus) = &mut self.system_bus {
                    bus.address = u64::from(value);
                    if bus.control & sbcs::SBREADONADDR != 0 {
                        self.bus_access(false);
                    }
                }
            }
            dm::SBDATA0 => {
                if let Some(bus) = &mut self.system_bus {
                    bus.data[0] = value;
                    self.bus_access(true);
                }
            }
            _ => {}
        }
        true
    }

    fn dmstatus(&self) -> u32 {
        let mut value = u32::from(self.version) | dmstatus::AUTHENTICATED;
        if self.impebreak {
            value |= dmstatus::IMPEBREAK;
        }
        if self.has_reset_halt_req {
            value |= dmstatus::HASRESETHALTREQ;
        }
        let Some(index) = self.selected() else {
            return value | dmstatus::ANYNONEXISTENT | dmstatus::ALLNONEXISTENT;
        };
        let hart = &self.harts[index];
        if self.in_reset || self.reset_line || !hart.powered {
            return value | dmstatus::ANYUNAVAIL | dmstatus::ALLUNAVAIL;
        }
        // anyhalted and allhalted, or anyrunning and allrunning.
        value |= if hart.halted { 0x3 << 8 } else { 0x3 << 10 };
        if hart.resume_ack {
            value |= 0x3 << 16;
        }
        if hart.have_reset {
            value |= dmstatus::ANYHAVERESET | dmstatus::ALLHAVERESET;
        }
        value
    }

    fn write_dmcontrol(&mut self, value: u32) {
        if value & dmcontrol::DMACTIVE == 0 {
            // Resets the module, not the harts.
            self.active = false;
            self.hartsel = 0;
            self.data = [0; 12];
            self.progbuf = [0; 16];
            self.cmderr = 0;
            self.running = None;
            if let Some(bus) = &mut self.system_bus {
                *bus = SystemBus::default();
            }
            return;
        }
        self.active = true;
        self.hartsel = dmcontrol::hartsel_of(value) & 0x3FF;
        let halt_request = value & dmcontrol::HALTREQ != 0;
        if value & dmcontrol::NDMRESET != 0 {
            self.in_reset = true;
        } else if self.in_reset {
            self.in_reset = false;
            let selected = self.selected();
            for (i, hart) in self.harts.iter_mut().enumerate() {
                if !hart.powered {
                    continue;
                }
                hart.reset();
                if hart.reset_halt_req {
                    hart.halt(5);
                } else if halt_request && Some(i) == selected {
                    hart.halt(3);
                }
            }
        }
        let has_reset_halt_req = self.has_reset_halt_req;
        let in_reset = self.in_reset || self.reset_line;
        let Some(index) = self.selected() else {
            return;
        };
        let hart = &mut self.harts[index];
        if value & dmcontrol::ACKHAVERESET != 0 {
            hart.have_reset = false;
        }
        if has_reset_halt_req {
            if value & dmcontrol::SETRESETHALTREQ != 0 {
                hart.reset_halt_req = true;
            } else if value & dmcontrol::CLRRESETHALTREQ != 0 {
                hart.reset_halt_req = false;
            }
        }
        if in_reset || !hart.powered {
            return;
        }
        if halt_request {
            if !hart.halted {
                hart.halt(3);
            }
        } else if value & dmcontrol::RESUMEREQ != 0 {
            hart.resume_ack = false;
            if hart.halted {
                hart.resume();
            }
        }
    }

    // ----- Abstract commands -----

    fn execute(&mut self, command: u32) {
        self.commands += 1;
        if self.command_time == 0 {
            self.finish(command);
        } else {
            self.running = Some((command, self.command_time));
        }
    }

    fn finish(&mut self, command: u32) {
        if let Err(cmderr) = self.try_execute(command) {
            self.command_error(cmderr);
        }
    }

    fn try_execute(&mut self, command: u32) -> std::result::Result<(), u8> {
        const NOT_SUPPORTED: u8 = 2;
        const EXCEPTION: u8 = 3;
        const HALT_RESUME: u8 = 4;
        if command >> 24 != 0 {
            return Err(NOT_SUPPORTED);
        }
        let index = self.selected().ok_or(HALT_RESUME)?;
        if !self.harts[index].halted || self.in_reset {
            return Err(HALT_RESUME);
        }
        let size = (command >> 20) & 0x7;
        let postexec = command & (1 << 18) != 0;
        let transfer = command & (1 << 17) != 0;
        let write = command & (1 << 16) != 0;
        let regno = (command & 0xFFFF) as u16;
        if transfer {
            let xlen = self.harts[index].xlen;
            let bits = match size {
                2 => 32,
                3 if xlen == 64 => 64,
                _ => return Err(NOT_SUPPORTED),
            };
            let size_mask = if bits == 64 {
                u64::MAX
            } else {
                u64::from(u32::MAX)
            };
            let hart = &mut self.harts[index];
            match regno {
                0x1000..=0x101F => {
                    let n = usize::from(regno - 0x1000);
                    if write {
                        let value = u64::from(self.data[0]) | (u64::from(self.data[1]) << 32);
                        if n != 0 {
                            hart.gprs[n] = value & size_mask;
                        }
                    } else {
                        let value = if n == 0 { 0 } else { hart.gprs[n] } & size_mask;
                        self.data[0] = value as u32;
                        if bits == 64 {
                            self.data[1] = (value >> 32) as u32;
                        }
                    }
                }
                0x0000..=0x0FFF if hart.abstract_csr => {
                    if write {
                        let value = u64::from(self.data[0])
                            | if bits == 64 {
                                u64::from(self.data[1]) << 32
                            } else {
                                0
                            };
                        hart.write_csr(regno, value).ok_or(EXCEPTION)?;
                    } else {
                        let value = hart.read_csr(regno).ok_or(EXCEPTION)? & size_mask;
                        self.data[0] = value as u32;
                        if bits == 64 {
                            self.data[1] = (value >> 32) as u32;
                        }
                    }
                }
                _ => return Err(NOT_SUPPORTED),
            }
        }
        if postexec {
            self.run_program(index).map_err(|()| EXCEPTION)?;
        }
        Ok(())
    }

    /// Runs the program buffer on hart `index` until `ebreak`.
    fn run_program(&mut self, index: usize) -> std::result::Result<(), ()> {
        for i in 0..self.progbuf_size {
            let word = self.progbuf[i];
            if word == inst::EBREAK {
                return Ok(());
            }
            self.run_instruction(index, word)?;
        }
        if self.impebreak { Ok(()) } else { Err(()) }
    }

    fn run_instruction(&mut self, index: usize, word: u32) -> std::result::Result<(), ()> {
        let opcode = word & 0x7F;
        let rd = ((word >> 7) & 0x1F) as usize;
        let funct3 = (word >> 12) & 0x7;
        let rs1 = ((word >> 15) & 0x1F) as usize;
        let rs2 = ((word >> 20) & 0x1F) as usize;
        let imm_i = i64::from((word as i32) >> 20) as u64;
        let imm_s = i64::from(((word as i32) >> 25) << 5 | ((word >> 7) & 0x1F) as i32) as u64;
        let (xlen, mask) = {
            let hart = &self.harts[index];
            (hart.xlen, hart.mask())
        };
        let reg = |this: &Self, n: usize| if n == 0 { 0 } else { this.harts[index].gprs[n] };
        let set = |this: &mut Self, n: usize, value: u64| {
            if n != 0 {
                this.harts[index].gprs[n] = value & mask;
            }
        };
        match opcode {
            // Loads.
            0x03 => {
                let (bytes, signed) = match (funct3, xlen) {
                    (0, _) => (1, true),
                    (1, _) => (2, true),
                    (2, _) => (4, true),
                    (3, 64) => (8, false),
                    (4, _) => (1, false),
                    (5, _) => (2, false),
                    (6, 64) => (4, false),
                    _ => return Err(()),
                };
                let address = reg(self, rs1).wrapping_add(imm_i) & mask;
                if !address.is_multiple_of(bytes as u64) {
                    return Err(());
                }
                let data = self.read_memory(address, bytes).ok_or(())?;
                let mut value = data
                    .iter()
                    .rev()
                    .fold(0u64, |acc, &b| (acc << 8) | u64::from(b));
                if signed && bytes < 8 {
                    let shift = 64 - 8 * bytes as u32;
                    value = (((value << shift) as i64) >> shift) as u64;
                }
                set(self, rd, value);
            }
            // Stores.
            0x23 => {
                let bytes = match (funct3, xlen) {
                    (0, _) => 1,
                    (1, _) => 2,
                    (2, _) => 4,
                    (3, 64) => 8,
                    _ => return Err(()),
                };
                let address = reg(self, rs1).wrapping_add(imm_s) & mask;
                if !address.is_multiple_of(bytes as u64) {
                    return Err(());
                }
                let value = reg(self, rs2).to_le_bytes();
                if !self.write_memory(address, &value[..bytes]) {
                    return Err(());
                }
            }
            // addi.
            0x13 if funct3 == 0 => {
                let value = reg(self, rs1).wrapping_add(imm_i);
                set(self, rd, value);
            }
            // fence.i.
            0x0F if funct3 == 1 => {
                let hart = &mut self.harts[index];
                if !hart.has_fence_i {
                    return Err(());
                }
                hart.code_is_stale = false;
            }
            // fence.
            0x0F => {}
            // csrrw, csrrs and csrrc.
            0x73 if (1..=3).contains(&funct3) => {
                let number = (word >> 20) as u16;
                let source = reg(self, rs1);
                let hart = &mut self.harts[index];
                let old = hart.read_csr(number).ok_or(())?;
                let new = match funct3 {
                    1 => Some(source),
                    2 if rs1 != 0 => Some(old | source),
                    3 if rs1 != 0 => Some(old & !source),
                    _ => None,
                };
                if let Some(new) = new {
                    hart.write_csr(number, new).ok_or(())?;
                }
                set(self, rd, old);
            }
            _ => return Err(()),
        }
        Ok(())
    }

    // ----- System Bus Access -----

    fn bus_access(&mut self, write: bool) {
        let Some(bus) = self.system_bus.clone() else {
            return;
        };
        if bus.error != 0 || bus.busy_error {
            return;
        }
        let bytes = 1usize << ((bus.control >> 17) & 0x7);
        let error = if bytes > 4 {
            4
        } else if !bus.address.is_multiple_of(bytes as u64) {
            3
        } else if write {
            let data = bus.data[0].to_le_bytes();
            if self.write_memory(bus.address, &data[..bytes]) {
                0
            } else {
                2
            }
        } else {
            match self.read_memory(bus.address, bytes) {
                Some(data) => {
                    let value = data
                        .iter()
                        .rev()
                        .fold(0u32, |acc, &b| (acc << 8) | u32::from(b));
                    if let Some(bus) = &mut self.system_bus {
                        bus.data[0] = value;
                    }
                    0
                }
                None => 2,
            }
        };
        let bus_time = self.bus_time;
        if let Some(bus) = &mut self.system_bus {
            bus.accesses += 1;
            bus.busy = Some(bus_time);
            bus.error = error;
            if error == 0 && bus.control & sbcs::SBAUTOINCREMENT != 0 {
                bus.address = (bus.address + bytes as u64) & u64::from(u32::MAX);
            }
        }
    }
}

impl Dmi for SimDebugModule {
    fn run(&mut self, ops: &[DmiOp]) -> Result<Vec<u32>> {
        let mut reads = Vec::new();
        for op in ops {
            match *op {
                DmiOp::Read(address) => reads.push(
                    self.dmi_read(address)
                        .ok_or_else(|| Error::Target("DMI read failed".into()))?,
                ),
                DmiOp::Write(address, value) => {
                    if !self.dmi_write(address, value) {
                        return Err(Error::Target("DMI write failed".into()));
                    }
                }
            }
        }
        Ok(reads)
    }
}

/// A [`SimDebugModule`] shared between a [`SimDtm`] on a simulated chain and the test
/// that inspects it.
pub type SharedModule = Arc<Mutex<SimDebugModule>>;

/// A simulated RISC-V JTAG Debug Transport Module, for a
/// [`SimChain`](super::jtag::SimChain). See the [module docs](self).
#[derive(Debug)]
pub struct SimDtm {
    module: SharedModule,
    idcode: u32,
    version: u8,
    abits: usize,
    idle_hint: u8,
    required_idle: usize,
    idle: usize,
    in_progress: bool,
    busy: bool,
    failed: bool,
    result: (u32, u32),
}

impl SimDtm {
    /// A debug spec 1.0 DTM with IDCODE `idcode` and 7-bit DMI addresses in front of
    /// `module`, finishing each DMI operation at once.
    pub fn new(module: SimDebugModule, idcode: u32) -> Self {
        Self {
            module: Arc::new(Mutex::new(module)),
            idcode,
            version: 1,
            abits: 7,
            idle_hint: 0,
            required_idle: 0,
            idle: 0,
            in_progress: false,
            busy: false,
            failed: false,
            result: (0, 0),
        }
    }

    /// A DTM like [`new`](Self::new) in front of a module that is already shared, such as
    /// with a test that inspects it.
    pub fn with_module(module: SharedModule, idcode: u32) -> Self {
        let mut dtm = Self::new(SimDebugModule::new(Vec::new()), idcode);
        dtm.module = module;
        dtm
    }

    /// Makes each DMI operation take `cycles` Run-Test/Idle cycles, while `dtmcs.idle`
    /// suggests only `hint`.
    pub fn with_required_idle(mut self, cycles: usize, hint: u8) -> Self {
        self.required_idle = cycles;
        self.idle_hint = hint.min(7);
        self
    }

    /// Reports `version` in `dtmcs`: 0 for debug spec 0.11, 1 for 0.13 and 1.0.
    pub fn with_version(mut self, version: u8) -> Self {
        self.version = version;
        self
    }

    /// Uses `abits`-bit DMI addresses.
    pub fn with_abits(mut self, abits: usize) -> Self {
        self.abits = abits;
        self
    }

    /// The Debug Module, shared with the DTM.
    pub fn module(&self) -> SharedModule {
        Arc::clone(&self.module)
    }

    fn lock(&self) -> MutexGuard<'_, SimDebugModule> {
        self.module.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn finished(&self) -> bool {
        !self.in_progress || self.idle >= self.required_idle
    }
}

fn bits_of(value: u64, len: usize) -> Vec<bool> {
    (0..len).map(|i| i < 64 && value >> i & 1 != 0).collect()
}

fn value_of(bits: &[bool]) -> u64 {
    bits.iter()
        .take(64)
        .enumerate()
        .fold(0, |acc, (i, &b)| acc | u64::from(b) << i)
}

impl SimTap for SimDtm {
    fn ir_len(&self) -> usize {
        5
    }

    fn reset_instruction(&self) -> u64 {
        instruction::IDCODE
    }

    fn dr_len(&self, instruction: u64) -> usize {
        match instruction {
            instruction::IDCODE | instruction::DTMCS => 32,
            instruction::DMI => self.abits + 34,
            _ => 1,
        }
    }

    fn capture_dr(&mut self, instruction: u64) -> Vec<bool> {
        match instruction {
            instruction::IDCODE => bits_of(u64::from(self.idcode), 32),
            instruction::DTMCS => {
                let dmistat = if self.busy {
                    3
                } else if self.failed {
                    2
                } else {
                    0
                };
                let value = u64::from(self.version)
                    | ((self.abits as u64) << 4)
                    | (dmistat << 10)
                    | (u64::from(self.idle_hint) << 12);
                bits_of(value, 32)
            }
            instruction::DMI => {
                if !self.finished() {
                    self.busy = true;
                } else {
                    self.in_progress = false;
                }
                let status = if self.busy {
                    3
                } else if self.failed {
                    2
                } else {
                    0
                };
                let (address, data) = self.result;
                let value = (u64::from(address) << 34) | (u64::from(data) << 2) | status;
                bits_of(value, self.abits + 34)
            }
            _ => vec![false],
        }
    }

    fn update_dr(&mut self, instruction: u64, bits: &[bool]) {
        match instruction {
            instruction::DTMCS => {
                let value = value_of(bits) as u32;
                if value & (Dtmcs::DMIRESET | Dtmcs::DMIHARDRESET) != 0 {
                    self.busy = false;
                    self.failed = false;
                }
                if value & Dtmcs::DMIHARDRESET != 0 {
                    self.in_progress = false;
                }
            }
            instruction::DMI => {
                let value = value_of(bits);
                let op = value & 0x3;
                if op == 0 || self.busy || self.failed {
                    return;
                }
                if !self.finished() {
                    self.busy = true;
                    return;
                }
                let data = (value >> 2) as u32;
                let address = (value >> 34) as u32 & ((1 << self.abits) - 1);
                let outcome = match op {
                    1 => self.lock().dmi_read(address),
                    2 => self.lock().dmi_write(address, data).then_some(data),
                    _ => None,
                };
                match outcome {
                    Some(result) => self.result = (address, result),
                    None => self.failed = true,
                }
                self.in_progress = true;
                self.idle = 0;
            }
            _ => {}
        }
    }

    fn reset(&mut self) {
        self.busy = false;
        self.failed = false;
        self.in_progress = false;
    }

    fn idle(&mut self) {
        self.idle += 1;
    }

    fn unpowered(&self) -> Option<bool> {
        self.lock().unpowered
    }

    fn set_reset_line(&mut self, asserted: bool) {
        self.lock().set_reset_line(asserted);
    }
}
