//! The per-session worker thread.
//!
//! Each open session has one thread that owns the probe and the attached target. Clients
//! never touch the probe: every [`Session`](crate::Session) call sends a job to this
//! thread and awaits its answer, so calls from many clients are serialised onto the one
//! USB connection. Between jobs the worker polls the cores, so halts, resets and lockups
//! become events even when no client asked.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use dseg_core::Probe;
use dseg_core::cortex_m::{
    self, CoreRegister, CortexM, DHCSR_C_DEBUGEN, DHCSR_S_HALT, DHCSR_S_LOCKUP, DHCSR_S_RESET_ST,
    DHCSR_S_SLEEP, VectorCatch, dfsr, dwt, fault, fpb,
};
use dseg_core::memory::MemoryAccess;
use dseg_core::proto::Ack;
use dseg_core::target::{MemoryKind, Target};
use tokio::sync::broadcast;

use crate::contact::{self, Contact};
use crate::error::{Error, Result};
use crate::image::FlashImage;
use crate::types::*;

/// A probe the worker owns.
pub(crate) type BoxProbe = Box<dyn Probe + Send>;

/// A CMSIS-DAP packet transport the worker owns.
pub(crate) type BoxTransport = Box<dyn dseg_core::cmsis_dap::DapTransport + Send>;

/// State shared between a session's handles and its worker.
#[derive(Debug)]
pub(crate) struct Shared {
    pub state: RwLock<SessionState>,
}

/// What the worker knows about one core between polls.
#[derive(Debug, Clone)]
struct CoreTrack {
    run: RunState,
    reason: Option<HaltReason>,
    pc: Option<u64>,
    /// The next halt is the end of a single step.
    stepping: bool,
    /// The next halt follows a reset that asked to halt.
    reset_halt: bool,
    /// Breakpoint address held by each FPB comparator.
    breakpoints: Vec<Option<u64>>,
    /// Watchpoint held by each DWT comparator.
    watchpoints: Vec<Option<Watchpoint>>,
}

/// Everything the worker thread of a Cortex-M session owns.
pub(crate) struct ArmContext {
    pub target: Target<BoxProbe>,
    pub info: TargetInfo,
    pub session: SessionId,
    pub shared: Arc<Shared>,
    pub events: broadcast::Sender<Event>,
    cores: Vec<CoreTrack>,
    lost: Option<String>,
    contact: Contact,
    held_in_reset: bool,
    /// The exceptions that halt a core.
    vector_catch: VectorCatch,
    /// Leave halted cores halted when the session closes.
    leave_halted: bool,
    /// Software breakpoints: the address of each `BKPT` written into RAM, and the
    /// halfword it replaced.
    soft_breakpoints: BTreeMap<u64, u16>,
    /// The vector table of the program last loaded into RAM and started (or set up to
    /// start), for restarting it on chips that cannot be reset.
    ram_image: Option<u32>,
}

/// `BKPT #0`, the instruction a software breakpoint writes.
const BKPT: u16 = 0xBE00;

/// The DWT's name for `kind`.
fn dwt_kind(kind: WatchKind) -> dwt::WatchKind {
    match kind {
        WatchKind::Read => dwt::WatchKind::Read,
        WatchKind::Write => dwt::WatchKind::Write,
        WatchKind::ReadWrite => dwt::WatchKind::ReadWrite,
    }
}

/// The bytes of `[address, address + len)` that the halfword at `at` covers, as
/// (offset in the range, byte index in the halfword) pairs.
fn halfword_overlap(address: u64, len: u64, at: u64) -> impl Iterator<Item = (usize, usize)> {
    (0..2u64).filter_map(move |i| {
        let byte = at + i;
        (byte >= address && byte < address + len).then(|| ((byte - address) as usize, i as usize))
    })
}

impl std::fmt::Debug for ArmContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArmContext")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

/// Options the worker applies at attach.
#[derive(Debug, Clone)]
pub(crate) struct AttachSetup {
    pub halt: bool,
    pub catch_faults: bool,
    /// The target was attached under reset, so every core is halted on its first
    /// instruction.
    pub out_of_reset: bool,
    pub leave_halted: bool,
}

impl ArmContext {
    pub fn new(
        target: Target<BoxProbe>,
        info: TargetInfo,
        session: SessionId,
        shared: Arc<Shared>,
        events: broadcast::Sender<Event>,
    ) -> Self {
        let cores = info
            .cores
            .iter()
            .map(|c| CoreTrack {
                run: RunState::Unknown,
                reason: None,
                pc: None,
                stepping: false,
                reset_halt: false,
                breakpoints: vec![None; usize::from(c.breakpoints)],
                watchpoints: vec![None; usize::from(c.watchpoints)],
            })
            .collect();
        Self {
            target,
            info,
            session,
            shared,
            events,
            cores,
            lost: None,
            contact: Contact::default(),
            held_in_reset: false,
            vector_catch: VectorCatch::default(),
            leave_halted: false,
            soft_breakpoints: BTreeMap::new(),
            ram_image: None,
        }
    }

    /// Prepares every core: enables debug, clears stale breakpoints and watchpoints, sets
    /// vector catch, optionally halts, and reads the initial state. A core attached under
    /// reset is halted on its first instruction; it is let run unless a halt was asked for.
    pub fn setup(&mut self, setup: &AttachSetup) -> Result<()> {
        self.leave_halted = setup.leave_halted;
        if setup.catch_faults {
            self.vector_catch = VectorCatch::ALL_FAULTS;
        }
        for index in 0..self.cores.len() {
            self.arm(index)?;
            let mut core = self.target.core(index)?;
            if setup.halt {
                core.halt()?;
            } else if setup.out_of_reset {
                core.resume()?;
            }
        }
        let reason = match (setup.halt, setup.out_of_reset) {
            (true, true) => Some(HaltReason::ResetCatch),
            (true, false) => Some(HaltReason::Request),
            (false, _) => None,
        };
        for index in 0..self.cores.len() {
            self.observe(index, reason, false)?;
        }
        self.publish();
        Ok(())
    }

    /// Enables halting debug on core `index` and sets its breakpoint and watchpoint
    /// comparators and vector catch to what the session has them at.
    fn arm(&mut self, index: usize) -> dseg_core::Result<()> {
        let arch = self.target.description().cores[index].arch;
        let track = &self.cores[index];
        let mut core = self.target.core(index)?;
        core.enable_debug()?;
        let info = fpb::info(core.memory())?;
        for slot in 0..info.code_comparators {
            match track.breakpoints.get(usize::from(slot)).copied().flatten() {
                Some(address) => fpb::set_comparator(core.memory(), &info, slot, address)?,
                None => fpb::clear_comparator(core.memory(), &info, slot)?,
            }
        }
        fpb::set_enabled(core.memory(), true)?;
        for (slot, watchpoint) in track.watchpoints.iter().enumerate() {
            let slot = slot as u8;
            match watchpoint {
                Some(w) => dwt::set_watchpoint(
                    core.memory(),
                    arch,
                    slot,
                    w.address,
                    w.len,
                    dwt_kind(w.kind),
                )?,
                None => dwt::clear_watchpoint(core.memory(), slot)?,
            }
        }
        core.set_vector_catch(self.vector_catch)
    }

    /// Whether an earlier transfer lost the probe.
    pub fn is_lost(&self) -> bool {
        self.lost.is_some()
    }

    /// Whether no core is known to run code, so that polling can slow down.
    pub fn is_quiet(&self) -> bool {
        self.held_in_reset
            || self.contact.is_lost()
            || self.cores.iter().all(|c| c.run == RunState::Halted)
    }

    /// Marks the session closed and says so, once the worker has let the target go.
    pub fn finish(&mut self) {
        self.mark_detached();
        self.emit(EventKind::SessionClosed);
    }

    /// The attached chip, as the session describes it.
    pub fn info(&self) -> &TargetInfo {
        &self.info
    }

    /// Whether closing the session leaves halted cores halted.
    pub fn set_leave_halted(&mut self, leave: bool) {
        self.leave_halted = leave;
    }

    /// Hands the target back to its firmware and closes the probe: releases a reset held
    /// by the session, removes breakpoints, watchpoints and vector catch, lets halted cores
    /// run unless the session was opened to leave them halted, and turns halting debug off
    /// so that a later fault or `BKPT` does not freeze a board with no debugger attached.
    /// Best effort: a target that no longer answers is still let go.
    pub(crate) fn detach(&mut self) {
        if std::mem::take(&mut self.held_in_reset) {
            let _ = self.target.probe().set_reset(false);
        }
        for (address, original) in std::mem::take(&mut self.soft_breakpoints) {
            let _ = self
                .target
                .memory()
                .and_then(|mut m| m.write_bytes(address, &original.to_le_bytes()));
        }
        let _ = self.target.detach(self.leave_halted);
        let _ = self.target.probe().disconnect();
    }

    fn mark_detached(&mut self) {
        let mut state = self.shared.state.write().unwrap_or_else(|p| p.into_inner());
        state.attached = false;
        state.updated_us = now_us();
    }

    /// Fails with the probe-lost error if an earlier transfer lost the probe.
    pub fn check_alive(&self) -> Result<()> {
        match &self.lost {
            Some(m) => Err(Error::ProbeLost(m.clone())),
            None => Ok(()),
        }
    }

    /// Converts a chip-layer error, noting a lost probe and clearing sticky errors after a
    /// bus fault so that later accesses work.
    fn fail(&mut self, e: dseg_core::Error, address: u64, len: u64) -> Error {
        match e {
            dseg_core::Error::Ack {
                ack: Ack::Fault, ..
            } => {
                let _ = self.target.debug_port().clear_sticky_errors();
                Error::MemoryFault { address, len }
            }
            dseg_core::Error::Ack {
                ack: Ack::NoResponse,
                ..
            } => Error::NoTarget(
                "the target stopped answering (no acknowledge); it may have lost power or entered a deep sleep".into(),
            ),
            other => self.convert(other),
        }
    }

    fn convert(&mut self, e: dseg_core::Error) -> Error {
        let e = Error::from(e);
        if let Error::ProbeLost(m) = &e
            && self.lost.is_none()
        {
            self.lost = Some(m.clone());
            self.mark_detached();
            self.emit(EventKind::ProbeLost { message: m.clone() });
        }
        if self.contact.is_lost() && self.lost.is_none() {
            // Whatever the probe says now comes down to this.
            return contact::unreachable();
        }
        e
    }

    /// Sends an event. The shared state is published first, so a client that reads the
    /// state on seeing the event finds the change the event reports.
    fn emit(&self, kind: EventKind) {
        self.publish();
        let _ = self.events.send(Event {
            at_us: now_us(),
            session: Some(self.session),
            kind,
        });
    }

    /// Copies the tracked core states into the shared snapshot.
    fn publish(&self) {
        let mut state = self.shared.state.write().unwrap_or_else(|p| p.into_inner());
        state.cores = self
            .cores
            .iter()
            .enumerate()
            .map(|(i, c)| CoreState {
                id: CoreId(i as u8),
                run: c.run,
                halt_reason: c.reason,
                pc: c.pc,
            })
            .collect();
        state.attached = self.lost.is_none();
        state.updated_us = now_us();
    }

    pub fn core_index(&self, core: CoreId) -> Result<usize> {
        let index = usize::from(core.0);
        if index < self.cores.len() {
            Ok(index)
        } else {
            Err(Error::CoreNotFound(core))
        }
    }

    fn require_halted(&self, index: usize) -> Result<()> {
        match self.cores[index].run {
            RunState::Halted => Ok(()),
            RunState::Unreachable => Err(contact::unreachable()),
            _ => Err(Error::NotHalted(CoreId(index as u8))),
        }
    }

    pub fn core_state(&self, index: usize) -> CoreState {
        let c = &self.cores[index];
        CoreState {
            id: CoreId(index as u8),
            run: c.run,
            halt_reason: c.reason,
            pc: c.pc,
        }
    }

    pub fn snapshot(&self) -> SessionState {
        self.shared
            .state
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Reads every core's status and turns changes into events.
    pub fn poll(&mut self) -> Result<()> {
        self.check_alive()?;
        if self.held_in_reset {
            return self.poll_in_reset();
        }
        let observed = if self.contact.is_lost() {
            self.recover()
        } else {
            (0..self.cores.len())
                .try_for_each(|index| self.observe(index, None, true))
                .or_else(|e| {
                    if self.is_lost() {
                        return Err(e);
                    }
                    self.recover()
                })
        };
        if let Err(e) = observed {
            if !self.is_lost() && self.contact.failed() {
                for track in &mut self.cores {
                    track.run = RunState::Unreachable;
                    track.reason = None;
                    track.pc = None;
                    track.stepping = false;
                    track.reset_halt = false;
                }
                self.emit(EventKind::ContactLost {
                    message: e.to_string(),
                });
            }
            return Err(e);
        }
        self.contact.answered();
        self.publish();
        Ok(())
    }

    /// Connects again to a target that stopped answering, sets up the cores that lost
    /// their debug state with their power, reads their states and says what changed.
    fn recover(&mut self) -> Result<()> {
        self.target.reconnect().map_err(|e| self.convert(e))?;
        let before: Vec<RunState> = self.cores.iter().map(|c| c.run).collect();
        let mut was_reset = false;
        for index in 0..self.cores.len() {
            let (dhcsr, reset) = self.read_status(index)?;
            if reset {
                was_reset = true;
                let track = &mut self.cores[index];
                track.run = RunState::Unknown;
                track.stepping = false;
                track.reset_halt = false;
            }
            self.note_status(index, dhcsr, None, false)?;
        }
        if self.contact.answered() {
            self.emit(EventKind::ContactRestored);
        }
        if was_reset {
            self.emit(EventKind::Reset { kind: None });
        }
        for (index, before) in before.into_iter().enumerate() {
            if let Some(change) = contact::change(before, self.core_state(index), was_reset) {
                self.emit(change);
            }
        }
        Ok(())
    }

    /// Checks that the probe still answers while it holds the target in reset. The cores do
    /// nothing until they are let go, and on many chips can't be read meanwhile.
    fn poll_in_reset(&mut self) -> Result<()> {
        let read = self
            .target
            .debug_port()
            .read_dp(dseg_core::adi::DpRegister::CTRL_STAT);
        match read.map_err(|e| self.convert(e)) {
            Err(e @ Error::ProbeLost(_)) => Err(e),
            _ => Ok(()),
        }
    }

    /// Reads one core's `DHCSR` and updates its track. `known` is the halt reason when the
    /// caller already knows it; `notify` emits events for changes.
    fn observe(&mut self, index: usize, known: Option<HaltReason>, notify: bool) -> Result<()> {
        let (dhcsr, reset) = self.read_status(index)?;
        if reset && notify && !self.cores[index].reset_halt {
            self.emit(EventKind::Reset { kind: None });
        }
        self.note_status(index, dhcsr, known, notify)
    }

    /// Reads one core's `DHCSR`, and whether the core was reset since the last read. A core
    /// that lost its debug state, which only losing power does, is set up again first.
    fn read_status(&mut self, index: usize) -> Result<(u32, bool)> {
        let read = |this: &mut Self| {
            this.with_core(index, |c| {
                c.memory().read_u32(u64::from(cortex_m::regs::DHCSR))
            })
        };
        let dhcsr = read(self)?;
        let reset = dhcsr & DHCSR_S_RESET_ST != 0;
        if dhcsr & DHCSR_C_DEBUGEN != 0 {
            return Ok((dhcsr, reset));
        }
        self.arm(index)
            .map_err(|e| self.fail(e, u64::from(cortex_m::regs::DHCSR), 4))?;
        let dhcsr = read(self)?;
        Ok((dhcsr, reset || dhcsr & DHCSR_C_DEBUGEN != 0))
    }

    /// Updates core `index`'s track from the `DHCSR` just read. See
    /// [`observe`](Self::observe).
    fn note_status(
        &mut self,
        index: usize,
        dhcsr: u32,
        known: Option<HaltReason>,
        notify: bool,
    ) -> Result<()> {
        let before = self.cores[index].run;
        if dhcsr & DHCSR_S_HALT != 0 {
            if before != RunState::Halted || known.is_some() {
                self.on_halted(index, known, notify)?;
            }
        } else if dhcsr & DHCSR_S_LOCKUP != 0 {
            if before != RunState::LockedUp {
                let track = &mut self.cores[index];
                track.run = RunState::LockedUp;
                track.reason = Some(HaltReason::Lockup);
                track.pc = None;
                if notify {
                    self.emit(EventKind::Halted {
                        core: CoreId(index as u8),
                        reason: HaltReason::Lockup,
                        pc: None,
                    });
                }
            }
        } else {
            let run = if dhcsr & DHCSR_S_SLEEP != 0 {
                RunState::Sleeping
            } else {
                RunState::Running
            };
            let track = &mut self.cores[index];
            track.run = run;
            track.reason = None;
            track.pc = None;
            if notify && matches!(before, RunState::Halted | RunState::LockedUp) {
                self.emit(EventKind::Resumed {
                    core: CoreId(index as u8),
                });
            }
        }
        Ok(())
    }

    /// Records that core `index` is halted: works out why, reads PC and emits the event.
    fn on_halted(&mut self, index: usize, known: Option<HaltReason>, notify: bool) -> Result<()> {
        let stepping = std::mem::take(&mut self.cores[index].stepping);
        let reset_halt = std::mem::take(&mut self.cores[index].reset_halt);
        let watch_slots = self.cores[index].watchpoints.clone();
        let result = (|| -> dseg_core::Result<(u32, u32, u32)> {
            let mut core = self.target.core(index)?;
            let dfsr_bits = core.dfsr()?;
            core.clear_dfsr()?;
            let pc = core.read_core_reg(CoreRegister::Pc)?;
            let xpsr = core.read_core_reg(CoreRegister::Xpsr)?;
            Ok((dfsr_bits, pc, xpsr))
        })();
        let (dfsr_bits, pc, xpsr) = match result {
            Ok(v) => v,
            Err(e) => return Err(self.fail(e, u64::from(cortex_m::regs::DFSR), 4)),
        };
        let exception = (xpsr & 0x1FF) as u16;
        let reason = if let Some(reason) = known {
            reason
        } else if reset_halt {
            HaltReason::ResetCatch
        } else if dfsr_bits & dfsr::VCATCH != 0 {
            match fault::FaultKind::from_exception(exception) {
                Some(kind) => HaltReason::Fault {
                    fault: fault_kind(kind),
                },
                None => HaltReason::ResetCatch,
            }
        } else if dfsr_bits & dfsr::BKPT != 0 {
            HaltReason::Breakpoint {
                address: u64::from(pc),
            }
        } else if dfsr_bits & dfsr::DWTTRAP != 0 {
            HaltReason::Watchpoint {
                address: self.matched_watchpoint(index, &watch_slots),
            }
        } else if dfsr_bits & dfsr::EXTERNAL != 0 {
            HaltReason::External
        } else if stepping {
            HaltReason::Step
        } else if dfsr_bits & dfsr::HALTED != 0 {
            HaltReason::Request
        } else {
            HaltReason::Unknown
        };
        let track = &mut self.cores[index];
        track.run = RunState::Halted;
        track.reason = Some(reason);
        track.pc = Some(u64::from(pc));
        self.rearm_restored_soft_breakpoints();
        if notify {
            self.emit(EventKind::Halted {
                core: CoreId(index as u8),
                reason,
                pc: Some(u64::from(pc)),
            });
        }
        Ok(())
    }

    /// The address of the watchpoint whose comparator matched, if one did.
    fn matched_watchpoint(&mut self, index: usize, slots: &[Option<Watchpoint>]) -> Option<u64> {
        let mut core = self.target.core(index).ok()?;
        for (slot, wp) in slots.iter().enumerate() {
            if let Some(wp) = wp {
                let function = dwt::function(core.memory(), slot as u8).ok()?;
                if function & dwt::FUNCTION_MATCHED != 0 {
                    return Some(wp.address);
                }
            }
        }
        // With one watchpoint set, it must be the one.
        let mut set = slots.iter().flatten();
        match (set.next(), set.next()) {
            (Some(wp), None) => Some(wp.address),
            _ => None,
        }
    }

    fn with_core<R>(
        &mut self,
        index: usize,
        f: impl FnOnce(&mut CortexM<dseg_core::adi::MemAp<'_, BoxProbe>>) -> dseg_core::Result<R>,
    ) -> Result<R> {
        self.check_alive()?;
        let result = self.target.core(index).and_then(|mut core| f(&mut core));
        result.map_err(|e| self.fail(e, u64::from(cortex_m::regs::DHCSR), 4))
    }

    // Run control.

    pub fn halt(&mut self, core: CoreId) -> Result<CoreState> {
        let index = self.core_index(core)?;
        if self.cores[index].run == RunState::Halted {
            return Ok(self.core_state(index));
        }
        if self.held_in_reset {
            return Err(Error::InvalidArgument(
                "the target is held in reset; reset it with a halt to stop it on its first \
                 instruction"
                    .into(),
            ));
        }
        self.with_core(index, |c| c.halt())?;
        self.on_halted(index, Some(HaltReason::Request), true)?;
        self.publish();
        Ok(self.core_state(index))
    }

    /// Lets a core run. While the session holds the target in reset, lets go of the reset,
    /// after which every core runs.
    pub fn resume(&mut self, core: CoreId) -> Result<CoreState> {
        let index = self.core_index(core)?;
        self.check_alive()?;
        if self.held_in_reset {
            self.reset(ResetKind::Run, None)?;
            return Ok(self.core_state(index));
        }
        if self.cores[index].run == RunState::Halted {
            self.step_over_breakpoint(index)?;
        }
        self.with_core(index, |c| c.resume())?;
        let track = &mut self.cores[index];
        let was = track.run;
        track.run = RunState::Running;
        track.reason = None;
        track.pc = None;
        if was != RunState::Running {
            self.emit(EventKind::Resumed { core });
        }
        // The core may halt again at once (a breakpoint at the next instruction).
        self.observe(index, None, true)?;
        self.publish();
        Ok(self.core_state(index))
    }

    /// Gets past a breakpoint at the current PC, so that resuming or stepping does not stop
    /// at it again, and returns whether that took the core one instruction on. A hardware
    /// breakpoint is stepped over with its comparator disabled, and a software one with
    /// the original instruction put back for the step. PC moves past a `BKPT` instruction
    /// in the firmware itself (see [`CortexM::skip_bkpt`]).
    fn step_over_breakpoint(&mut self, index: usize) -> Result<bool> {
        let Some(pc) = self.cores[index].pc else {
            return Ok(false);
        };
        if let Some(slot) = self.cores[index]
            .breakpoints
            .iter()
            .position(|b| *b == Some(pc))
        {
            self.with_core(index, |c| {
                let info = fpb::info(c.memory())?;
                fpb::clear_comparator(c.memory(), &info, slot as u8)?;
                let stepped = c.step();
                fpb::set_comparator(c.memory(), &info, slot as u8, pc)?;
                stepped
            })?;
            return Ok(true);
        }
        if let Some(&original) = self.soft_breakpoints.get(&pc) {
            self.with_core(index, |c| {
                c.memory().write_bytes(pc, &original.to_le_bytes())?;
                let stepped = c.step();
                c.memory().write_bytes(pc, &BKPT.to_le_bytes())?;
                stepped
            })?;
            return Ok(true);
        }
        // Code that can't be read is no reason not to run it.
        match self.with_core(index, |c| c.skip_bkpt(pc as u32)) {
            Err(Error::MemoryFault { .. }) => Ok(false),
            skipped => skipped,
        }
    }

    pub fn step(&mut self, core: CoreId) -> Result<CoreState> {
        let index = self.core_index(core)?;
        self.require_halted(index)?;
        if !self.step_over_breakpoint(index)? {
            self.with_core(index, |c| c.step())?;
        }
        self.on_halted(index, Some(HaltReason::Step), true)?;
        self.publish();
        Ok(self.core_state(index))
    }

    /// Resets the target. On chips where a reset would close debug access (the
    /// STM32N6), core 0 is started again from a program's vector table in RAM instead:
    /// `vector_table` when given and valid, else the table `VTOR` points at when it lies in
    /// RAM, else the program last loaded into RAM.
    pub fn reset(&mut self, kind: ResetKind, vector_table: Option<u64>) -> Result<ResetReport> {
        self.check_alive()?;
        if dseg_core::chips::resets_close_debug(self.target.description()) {
            return self.restart_without_reset(kind, vector_table);
        }
        match kind {
            ResetKind::Hold => {
                self.target
                    .probe()
                    .set_reset(true)
                    .map_err(|e| self.convert(e))?;
                self.held_in_reset = true;
                for track in &mut self.cores {
                    track.run = RunState::InReset;
                    track.reason = None;
                    track.pc = None;
                }
            }
            ResetKind::Run | ResetKind::Halt => {
                if std::mem::take(&mut self.held_in_reset) {
                    self.target
                        .probe()
                        .set_reset(false)
                        .map_err(|e| self.convert(e))?;
                    std::thread::sleep(Duration::from_millis(10));
                }
                if kind == ResetKind::Halt {
                    self.cores[0].reset_halt = true;
                    self.with_core(0, |c| c.reset_and_halt())?;
                } else {
                    self.with_core(0, |c| c.reset_and_run())?;
                }
            }
        }
        self.emit(EventKind::Reset { kind: Some(kind) });
        if kind != ResetKind::Hold {
            for index in 0..self.cores.len() {
                let known =
                    (kind == ResetKind::Halt && index == 0).then_some(HaltReason::ResetCatch);
                self.observe(index, known, true)?;
            }
        }
        self.publish();
        Ok(ResetReport {
            state: self.snapshot(),
            restarted_from: None,
        })
    }

    /// The reset of a chip that a reset would lock out: halts every core, then starts core
    /// 0 from a vector table in RAM as a reset into it would, and halts it there or lets it
    /// run. Holding the chip in reset is refused.
    fn restart_without_reset(
        &mut self,
        kind: ResetKind,
        vector_table: Option<u64>,
    ) -> Result<ResetReport> {
        let chip = self.target.description().name.clone();
        if kind == ResetKind::Hold {
            return Err(Error::Unsupported(format!(
                "holding the {chip} in reset would close its debug access until the board is \
                 power-cycled"
            )));
        }
        for index in 0..self.cores.len() {
            self.halt(CoreId(index as u8))?;
        }
        let (table, stack, entry) = self.restart_table(vector_table, &chip)?;
        self.quiet_interrupts()?;
        self.start_from_table(table, stack, entry)?;
        for (register, value) in [
            (CoreRegister::Primask, 0),
            (CoreRegister::Basepri, 0),
            (CoreRegister::Faultmask, 0),
        ] {
            let present = self.info.cores[0]
                .registers
                .contains(&Register::Arm(register));
            if present {
                self.write_register(CoreId(0), Register::Arm(register), value)?;
            }
        }
        self.ram_image = Some(table);
        self.emit(EventKind::Reset { kind: Some(kind) });
        self.on_halted(0, Some(HaltReason::ResetCatch), true)?;
        if kind == ResetKind::Run {
            self.resume(CoreId(0))?;
        }
        self.publish();
        Ok(ResetReport {
            state: self.snapshot(),
            restarted_from: Some(u64::from(table)),
        })
    }

    /// The vector table to restart from, with its initial stack pointer and entry point:
    /// the first of `given`, the table `VTOR` points at, and the program last loaded into
    /// RAM that holds a valid table in RAM.
    fn restart_table(&mut self, given: Option<u64>, chip: &str) -> Result<(u32, u32, u32)> {
        let vtor_address = u64::from(cortex_m::regs::VTOR);
        let vtor = self
            .target
            .memory()
            .and_then(|mut m| m.read_u32(vtor_address));
        let vtor = vtor.map_err(|e| self.fail(e, vtor_address, 4))?;
        let candidates = [
            (given, "the vector table asked for"),
            (Some(u64::from(vtor)), "the vector table VTOR points at"),
            (
                self.ram_image.map(u64::from),
                "the program last loaded into RAM",
            ),
        ];
        let mut tried = Vec::new();
        for (candidate, what) in candidates {
            let Some(table) = candidate else { continue };
            match self.vector_table_at(table)? {
                Ok((stack, entry)) => return Ok((table as u32, stack, entry)),
                Err(why) => tried.push(format!("{what} ({table:#x}) {why}")),
            }
        }
        Err(Error::Unsupported(format!(
            "a reset would close the {chip}'s debug access until the board is \
             power-cycled, so the core is started again from a program's vector table in \
             RAM instead, and there is none to start: {}. Load a program into RAM first",
            tried.join("; ")
        )))
    }

    /// Whether a valid vector table in RAM is at `table`: aligned as `VTOR` needs, with an
    /// initial stack pointer in RAM and a Thumb reset vector into RAM. `Ok(Err(why))` when
    /// there is none; `Err` when the target could not be read.
    fn vector_table_at(&mut self, table: u64) -> Result<std::result::Result<(u32, u32), String>> {
        let ram = |description: &dseg_core::target::TargetDescription, address: u64, len: u64| {
            description.memory.iter().any(|r| {
                r.kind == MemoryKind::Ram && r.contains(address) && address + len <= r.end()
            })
        };
        if table > u64::from(u32::MAX) || !table.is_multiple_of(128) {
            return Ok(Err("is not aligned to 128 bytes, as VTOR needs".into()));
        }
        if !ram(self.target.description(), table, 8) {
            return Ok(Err("is not in RAM".into()));
        }
        let mut words = [0u8; 8];
        let read = self
            .target
            .memory()
            .and_then(|mut m| m.read_bytes(table, &mut words));
        read.map_err(|e| self.fail(e, table, 8))?;
        let stack = u32::from_le_bytes([words[0], words[1], words[2], words[3]]);
        let reset = u32::from_le_bytes([words[4], words[5], words[6], words[7]]);
        let description = self.target.description();
        let stack_in_ram = description.memory.iter().any(|r| {
            r.kind == MemoryKind::Ram && u64::from(stack) > r.start && u64::from(stack) <= r.end()
        });
        if !stack_in_ram {
            return Ok(Err(format!(
                "holds no vector table: its initial stack pointer {stack:#x} is not in RAM"
            )));
        }
        if reset & 1 == 0 || !ram(description, u64::from(reset & !1), 2) {
            return Ok(Err(format!(
                "holds no vector table: its reset vector {reset:#x} is not a Thumb address in \
                 RAM"
            )));
        }
        Ok(Ok((stack, reset & !1)))
    }

    /// Clears what a reset would clear that could disturb a program started again without
    /// one: the active state of every exception (`AIRCR.VECTCLRACTIVE`, which also puts the
    /// core back in Thread mode, so that a restart from a fault handler does not leave the
    /// program running at HardFault priority), the fault status registers, SysTick, every
    /// interrupt the NVIC has enabled or pending, and pending SysTick and PendSV exceptions.
    /// The core must be halted.
    fn quiet_interrupts(&mut self) -> Result<()> {
        const SYST_CSR: u64 = 0xE000_E010;
        const NVIC_ICER: u64 = 0xE000_E180;
        const NVIC_ICPR: u64 = 0xE000_E280;
        const ICSR_PENDSVCLR: u32 = 1 << 27;
        const ICSR_PENDSTCLR: u32 = 1 << 25;
        const AIRCR_VECTCLRACTIVE: u32 = 1 << 1;
        // AIRCR's bits 3 to 15 hold settings to keep (PRIGROUP and, with the Security
        // Extension, SYSRESETREQS, BFHFNMINS and PRIS); bits 0 to 2 are VECTRESET,
        // VECTCLRACTIVE and SYSRESETREQ, of which only VECTCLRACTIVE is set.
        let aircr_address = u64::from(cortex_m::regs::AIRCR);
        let aircr = self
            .target
            .memory()
            .and_then(|mut m| m.read_u32(aircr_address));
        let aircr = aircr.map_err(|e| self.fail(e, aircr_address, 4))?;
        let aircr = cortex_m::AIRCR_VECTKEY | (aircr & 0xFFF8) | AIRCR_VECTCLRACTIVE;
        debug_assert_eq!(aircr & cortex_m::AIRCR_SYSRESETREQ, 0);
        let mut writes = vec![
            (aircr_address, aircr),
            (u64::from(cortex_m::regs::CFSR), u32::MAX),
            (u64::from(cortex_m::regs::HFSR), u32::MAX),
            (SYST_CSR, 0),
            (
                u64::from(cortex_m::regs::ICSR),
                ICSR_PENDSVCLR | ICSR_PENDSTCLR,
            ),
        ];
        // 16 registers each cover the 496 interrupts the architecture allows; those a chip
        // does not implement ignore writes.
        for n in 0..16u64 {
            writes.push((NVIC_ICER + 4 * n, u32::MAX));
            writes.push((NVIC_ICPR + 4 * n, u32::MAX));
        }
        for (address, value) in writes {
            let result = self
                .target
                .memory()
                .and_then(|mut m| m.write_u32(address, value));
            result.map_err(|e| self.fail(e, address, 4))?;
        }
        Ok(())
    }

    // Registers.

    pub fn read_registers(
        &mut self,
        core: CoreId,
        regs: &[Register],
    ) -> Result<Vec<RegisterValue>> {
        let index = self.core_index(core)?;
        self.require_halted(index)?;
        let arm = regs
            .iter()
            .map(|r| arm_register(*r))
            .collect::<Result<Vec<CoreRegister>>>()?;
        self.with_core(index, |c| {
            regs.iter()
                .zip(arm)
                .map(|(r, a)| {
                    c.read_core_reg(a).map(|v| RegisterValue {
                        register: *r,
                        value: u64::from(v),
                    })
                })
                .collect()
        })
    }

    pub fn write_register(&mut self, core: CoreId, reg: Register, value: u64) -> Result<()> {
        let index = self.core_index(core)?;
        self.require_halted(index)?;
        let arm = arm_register(reg)?;
        let value = u32::try_from(value).map_err(|_| {
            Error::InvalidArgument(format!("{value:#x} does not fit a 32-bit register"))
        })?;
        self.with_core(index, |c| c.write_core_reg(arm, value))?;
        if arm == CoreRegister::Pc {
            self.cores[index].pc = Some(u64::from(value));
            self.publish();
        }
        Ok(())
    }

    // Breakpoints and watchpoints.

    pub fn breakpoints(&self, core: CoreId) -> Result<Vec<Breakpoint>> {
        let index = self.core_index(core)?;
        let hardware = self.cores[index]
            .breakpoints
            .iter()
            .enumerate()
            .filter_map(|(slot, b)| {
                b.map(|address| Breakpoint {
                    address,
                    comparator: Some(slot as u8),
                })
            });
        let software = self.soft_breakpoints.keys().map(|&address| Breakpoint {
            address,
            comparator: None,
        });
        Ok(hardware.chain(software).collect())
    }

    /// Whether a breakpoint at `address` needs to be a software one: the FPB is
    /// revision 1, which only matches code below `0x2000_0000`, and the address is in RAM.
    fn needs_soft_breakpoint(&mut self, index: usize, address: u64) -> Result<bool> {
        if address < 0x2000_0000 || address & 1 != 0 {
            return Ok(false);
        }
        let in_ram =
            self.target.description().memory.iter().any(|r| {
                r.kind == MemoryKind::Ram && r.contains(address) && r.contains(address + 1)
            });
        if !in_ram {
            return Ok(false);
        }
        let info = self.with_core(index, |c| fpb::info(c.memory()))?;
        Ok(info.revision == 1)
    }

    /// Writes a `BKPT` over the instruction at `address` in RAM, keeping the original.
    fn set_soft_breakpoint(&mut self, address: u64) -> Result<Breakpoint> {
        let result = self.target.memory().and_then(|mut m| {
            let mut original = [0u8; 2];
            m.read_bytes(address, &mut original)?;
            m.write_bytes(address, &BKPT.to_le_bytes())?;
            let mut back = [0u8; 2];
            m.read_bytes(address, &mut back)?;
            if u16::from_le_bytes(back) != BKPT {
                m.write_bytes(address, &original)?;
                return Err(dseg_core::Error::Target(format!(
                    "the memory at {address:#010x} did not keep the breakpoint instruction"
                )));
            }
            Ok(u16::from_le_bytes(original))
        });
        let original = result.map_err(|e| self.fail(e, address, 2))?;
        self.soft_breakpoints.insert(address, original);
        Ok(Breakpoint {
            address,
            comparator: None,
        })
    }

    /// Forgets software breakpoints whose `BKPT` was overwritten, such as by loading a
    /// new image, so that clearing one later does not write a stale instruction back.
    fn drop_overwritten_soft_breakpoints(&mut self) {
        let addresses: Vec<u64> = self.soft_breakpoints.keys().copied().collect();
        for address in addresses {
            let mut now = [0u8; 2];
            let read = self
                .target
                .memory()
                .and_then(|mut m| m.read_bytes(address, &mut now));
            if read.is_err() || u16::from_le_bytes(now) != BKPT {
                self.soft_breakpoints.remove(&address);
            }
        }
    }

    /// Checks software breakpoints after the firmware ran, which may have written over
    /// their `BKPT`s: start-up code copies functions that run from RAM into place after
    /// every reset. A breakpoint whose original instruction was written back is armed
    /// again. One whose halfword now holds anything else is forgotten, since it no longer
    /// marks the instruction it was set on, and writing a `BKPT` there could corrupt
    /// data. Best effort: memory that cannot be read or written is left alone.
    fn rearm_restored_soft_breakpoints(&mut self) {
        let breakpoints: Vec<(u64, u16)> = self
            .soft_breakpoints
            .iter()
            .map(|(&a, &o)| (a, o))
            .collect();
        for (address, original) in breakpoints {
            let Ok(mut memory) = self.target.memory() else {
                return;
            };
            let mut now = [0u8; 2];
            if memory.read_bytes(address, &mut now).is_err() {
                continue;
            }
            let now = u16::from_le_bytes(now);
            if now == BKPT {
                continue;
            }
            if now == original {
                let _ = memory.write_bytes(address, &BKPT.to_le_bytes());
            } else {
                self.soft_breakpoints.remove(&address);
            }
        }
    }

    /// Shows the original instructions in place of software breakpoints in `data`, read
    /// from `address`. A halfword read whole that no longer holds a `BKPT` (the firmware
    /// wrote over it while running) is shown as it is.
    fn hide_soft_breakpoints(&self, address: u64, data: &mut [u8]) {
        let len = data.len() as u64;
        let first = address.saturating_sub(1);
        for (&at, &original) in self.soft_breakpoints.range(first..address + len) {
            let whole = at >= address && at + 2 <= address + len;
            if whole {
                let offset = (at - address) as usize;
                if u16::from_le_bytes([data[offset], data[offset + 1]]) != BKPT {
                    continue;
                }
            }
            let bytes = original.to_le_bytes();
            for (offset, i) in halfword_overlap(address, len, at) {
                data[offset] = bytes[i];
            }
        }
    }

    /// After `data` was written at `address`, takes the written bytes as the new original
    /// instructions of software breakpoints there and puts their `BKPT`s back.
    fn rearm_soft_breakpoints(&mut self, address: u64, data: &[u8]) -> Result<()> {
        let len = data.len() as u64;
        let first = address.saturating_sub(1);
        let hit: Vec<u64> = self
            .soft_breakpoints
            .range(first..address + len)
            .map(|(&at, _)| at)
            .collect();
        for at in hit {
            let mut bytes = self.soft_breakpoints[&at].to_le_bytes();
            for (offset, i) in halfword_overlap(address, len, at) {
                bytes[i] = data[offset];
            }
            self.soft_breakpoints.insert(at, u16::from_le_bytes(bytes));
            let result = self
                .target
                .memory()
                .and_then(|mut m| m.write_bytes(at, &BKPT.to_le_bytes()));
            result.map_err(|e| self.fail(e, at, 2))?;
        }
        Ok(())
    }

    pub fn set_breakpoint(&mut self, core: CoreId, address: u64) -> Result<Breakpoint> {
        let index = self.core_index(core)?;
        if self.soft_breakpoints.contains_key(&address) {
            return Ok(Breakpoint {
                address,
                comparator: None,
            });
        }
        let slots = &self.cores[index].breakpoints;
        if let Some(slot) = slots.iter().position(|b| *b == Some(address)) {
            return Ok(Breakpoint {
                address,
                comparator: Some(slot as u8),
            });
        }
        self.check_alive()?;
        if self.needs_soft_breakpoint(index, address)? {
            return self.set_soft_breakpoint(address);
        }
        let slots = &self.cores[index].breakpoints;
        let slot = slots
            .iter()
            .position(Option::is_none)
            .ok_or(Error::NoFreeComparator {
                core,
                what: "breakpoint",
                total: slots.len() as u8,
            })?;
        self.check_alive()?;
        let result = self.target.core(index).and_then(|mut c| {
            let info = fpb::info(c.memory())?;
            fpb::set_comparator(c.memory(), &info, slot as u8, address)
        });
        match result {
            Ok(()) => {}
            Err(dseg_core::Error::InvalidArgument(m)) => {
                return Err(Error::InvalidArgument(m.into()));
            }
            Err(dseg_core::Error::Unaligned { .. }) => {
                return Err(Error::InvalidArgument(
                    "breakpoint addresses must be halfword aligned".into(),
                ));
            }
            Err(e) => return Err(self.fail(e, address, 2)),
        }
        self.cores[index].breakpoints[slot] = Some(address);
        Ok(Breakpoint {
            address,
            comparator: Some(slot as u8),
        })
    }

    pub fn clear_breakpoint(&mut self, core: CoreId, address: u64) -> Result<bool> {
        let index = self.core_index(core)?;
        if let Some(original) = self.soft_breakpoints.remove(&address) {
            self.check_alive()?;
            let result = self
                .target
                .memory()
                .and_then(|mut m| m.write_bytes(address, &original.to_le_bytes()));
            result.map_err(|e| self.fail(e, address, 2))?;
            return Ok(true);
        }
        let Some(slot) = self.cores[index]
            .breakpoints
            .iter()
            .position(|b| *b == Some(address))
        else {
            return Ok(false);
        };
        self.with_core(index, |c| {
            let info = fpb::info(c.memory())?;
            fpb::clear_comparator(c.memory(), &info, slot as u8)
        })?;
        self.cores[index].breakpoints[slot] = None;
        Ok(true)
    }

    pub fn set_watchpoint(
        &mut self,
        core: CoreId,
        address: u64,
        len: u32,
        kind: WatchKind,
    ) -> Result<Watchpoint> {
        let index = self.core_index(core)?;
        let slots = &self.cores[index].watchpoints;
        let slot = slots
            .iter()
            .position(Option::is_none)
            .ok_or(Error::NoFreeComparator {
                core,
                what: "watchpoint",
                total: slots.len() as u8,
            })?;
        let arch = self.target.description().cores[index].arch;
        self.check_alive()?;
        let result = self.target.core(index).and_then(|mut c| {
            dwt::set_watchpoint(c.memory(), arch, slot as u8, address, len, dwt_kind(kind))
        });
        match result {
            Ok(()) => {}
            Err(dseg_core::Error::InvalidArgument(m)) => {
                return Err(Error::InvalidArgument(m.into()));
            }
            Err(dseg_core::Error::Unaligned { align, .. }) => {
                return Err(Error::InvalidArgument(format!(
                    "a {len}-byte watchpoint needs an address aligned to {align} bytes"
                )));
            }
            Err(e) => return Err(self.fail(e, address, u64::from(len))),
        }
        let wp = Watchpoint {
            address,
            len,
            kind,
            comparator: slot as u8,
        };
        self.cores[index].watchpoints[slot] = Some(wp);
        Ok(wp)
    }

    pub fn clear_watchpoint(&mut self, core: CoreId, address: u64) -> Result<bool> {
        let index = self.core_index(core)?;
        let Some(slot) = self.cores[index]
            .watchpoints
            .iter()
            .position(|w| w.is_some_and(|w| w.address == address))
        else {
            return Ok(false);
        };
        self.with_core(index, |c| dwt::clear_watchpoint(c.memory(), slot as u8))?;
        self.cores[index].watchpoints[slot] = None;
        Ok(true)
    }

    pub fn watchpoints(&self, core: CoreId) -> Result<Vec<Watchpoint>> {
        let index = self.core_index(core)?;
        Ok(self.cores[index]
            .watchpoints
            .iter()
            .flatten()
            .copied()
            .collect())
    }

    // Memory.

    pub fn read_memory(&mut self, address: u64, len: usize) -> Result<Vec<u8>> {
        self.check_alive()?;
        let mut out = vec![0u8; len];
        let result = self
            .target
            .memory()
            .and_then(|mut m| m.read_bytes(address, &mut out));
        result.map_err(|e| self.fail(e, address, len as u64))?;
        self.hide_soft_breakpoints(address, &mut out);
        Ok(out)
    }

    pub fn read_ranges(&mut self, ranges: &[(u64, usize)]) -> Result<Vec<Vec<u8>>> {
        ranges
            .iter()
            .map(|&(address, len)| self.read_memory(address, len))
            .collect()
    }

    pub fn read_words(&mut self, address: u64, count: usize) -> Result<Vec<u32>> {
        self.check_alive()?;
        let mut out = vec![0u32; count];
        let result = self
            .target
            .memory()
            .and_then(|mut m| m.read_block_u32(address, &mut out));
        match result {
            Ok(()) => {
                if !self.soft_breakpoints.is_empty() {
                    let mut bytes: Vec<u8> = out.iter().flat_map(|w| w.to_le_bytes()).collect();
                    self.hide_soft_breakpoints(address, &mut bytes);
                    let (chunks, _) = bytes.as_chunks::<4>();
                    for (word, chunk) in out.iter_mut().zip(chunks) {
                        *word = u32::from_le_bytes(*chunk);
                    }
                }
                Ok(out)
            }
            Err(dseg_core::Error::Unaligned { .. }) => Err(Error::InvalidArgument(
                "word reads need a 4-byte aligned address".into(),
            )),
            Err(e) => Err(self.fail(e, address, 4 * count as u64)),
        }
    }

    /// Refuses a write that overlaps a guarded range, unless `allowed` is that range.
    fn check_guard(&self, address: u64, len: u64, allowed: Option<&GuardedRange>) -> Result<()> {
        for range in &self.info.guarded {
            let overlaps = len > 0
                && address < range.start.saturating_add(range.size)
                && range.start < address.saturating_add(len);
            if overlaps && allowed != Some(range) {
                return Err(Error::Guarded {
                    range: range.clone(),
                });
            }
        }
        Ok(())
    }

    pub fn write_memory(
        &mut self,
        address: u64,
        data: &[u8],
        allowed: Option<&GuardedRange>,
    ) -> Result<()> {
        self.check_alive()?;
        self.check_guard(address, data.len() as u64, allowed)?;
        let result = self
            .target
            .memory()
            .and_then(|mut m| m.write_bytes(address, data));
        result.map_err(|e| self.fail(e, address, data.len() as u64))?;
        self.rearm_soft_breakpoints(address, data)
    }

    pub fn write_words(&mut self, address: u64, words: &[u32]) -> Result<()> {
        self.check_alive()?;
        self.check_guard(address, 4 * words.len() as u64, None)?;
        let result = self
            .target
            .memory()
            .and_then(|mut m| m.write_block_u32(address, words));
        match result {
            Ok(()) => {
                let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
                self.rearm_soft_breakpoints(address, &bytes)
            }
            Err(dseg_core::Error::Unaligned { .. }) => Err(Error::InvalidArgument(
                "word writes need a 4-byte aligned address".into(),
            )),
            Err(e) => Err(self.fail(e, address, 4 * words.len() as u64)),
        }
    }

    // Flash.

    /// Programs `image`: checks it against the guarded ranges, resets the chip and halts
    /// every core, runs the chip's flash driver and resets as asked. Chips that a reset
    /// would lock out (see [`dseg_core::chips::resets_close_debug`]) are halted instead of
    /// reset, before and after.
    pub fn flash(
        &mut self,
        image: &FlashImage,
        options: &FlashOptions,
        progress: Option<&tokio::sync::mpsc::UnboundedSender<FlashProgress>>,
    ) -> Result<FlashReport> {
        let started = Instant::now();
        self.check_alive()?;
        let mut segments = Vec::with_capacity(image.segments.len());
        for segment in &image.segments {
            let len = segment.data.len() as u64;
            for range in &self.info.guarded {
                let overlaps = len > 0
                    && segment.address < range.start.saturating_add(range.size)
                    && range.start < segment.address.saturating_add(len);
                if overlaps && !options.allow_guarded.contains(range) {
                    return Err(Error::Guarded {
                        range: range.clone(),
                    });
                }
            }
            let address = u32::try_from(segment.address)
                .ok()
                .filter(|a| a.checked_add(len as u32).is_some() || len == 0)
                .ok_or_else(|| {
                    Error::Image(format!(
                        "the segment at {:#x} lies beyond the 32-bit address space",
                        segment.address
                    ))
                })?;
            segments.push((address, segment.data.as_slice()));
        }
        let description = self.target.description().clone();
        let Some(mut driver) = dseg_core::chips::flash_driver(&description) else {
            let in_ram = |&(address, data): &(u32, &[u8])| {
                let end = u64::from(address) + data.len() as u64;
                description.memory.iter().any(|r| {
                    r.kind == MemoryKind::Ram && r.contains(u64::from(address)) && end <= r.end()
                })
            };
            if !segments.is_empty() && segments.iter().all(in_ram) {
                return self.load_into_ram(&segments, options, progress, started);
            }
            return Err(Error::Unsupported(format!(
                "flash programming for {}: no flash driver for this chip (images that lie \
                 entirely in RAM are loaded and started instead)",
                description.name
            )));
        };
        // Start from a reset that halts core 0 on its first instruction, before any
        // firmware runs, as other flash tools do. Firmware that ran before can leave a
        // watchdog counting, the MPU on, the flash controller locked or busy, the caches
        // on, or the core in a handler or unprivileged, and any of these can make the
        // flash routines fault, fail or be cut off by a reset part way through.
        //
        // A chip that a reset would lock out is only halted. Its "reset" restarts a
        // program in RAM instead (see `reset`), which is no help here: the flash routines
        // are about to overwrite RAM, and with no program in RAM it fails outright.
        let resets_close_debug = dseg_core::chips::resets_close_debug(&description);
        if !resets_close_debug {
            self.reset(ResetKind::Halt, None)?;
        }
        // Nothing may run from flash while it changes.
        for index in 0..self.cores.len() {
            self.halt(CoreId(index as u8))?;
        }
        let program_options = dseg_core::flash::ProgramOptions {
            verify: options.verify,
            skip_unchanged: options.skip_unchanged,
            erase_all: options.erase_all,
        };
        let mut report_progress = |p: dseg_core::flash::Progress| {
            if let Some(tx) = progress {
                let phase = match p.phase {
                    dseg_core::flash::Phase::Compare => FlashPhase::Compare,
                    dseg_core::flash::Phase::Erase => FlashPhase::Erase,
                    dseg_core::flash::Phase::Program => FlashPhase::Program,
                    dseg_core::flash::Phase::Verify => FlashPhase::Verify,
                };
                let _ = tx.send(FlashProgress {
                    phase,
                    done: p.done,
                    total: p.total,
                });
            }
        };
        let result = self.target.memory().and_then(|mut mem| {
            dseg_core::flash::program(
                &mut mem,
                driver.as_mut(),
                &description.memory,
                &segments,
                &program_options,
                &mut report_progress,
            )
        });
        // The flash routines used RAM, which may have held software breakpoints.
        self.drop_overwritten_soft_breakpoints();
        // The flash routines changed registers and left the core halted at a breakpoint
        // in RAM; record it as halted on request.
        let observed = self.on_halted(0, Some(HaltReason::Request), false);
        self.publish();
        let outcome = result.map_err(|e| self.convert(e))?;
        observed?;
        // A chip that a reset would lock out stays halted: a real reset would close its
        // debug access, and restarting whatever program was in RAM would run it over RAM
        // the flash routines have just used.
        let reset_skipped = options.reset_after.is_some() && resets_close_debug;
        if let Some(kind) = options.reset_after.filter(|_| !reset_skipped) {
            self.reset(kind, None)?;
        }
        Ok(FlashReport {
            bytes_programmed: outcome.bytes_programmed,
            sectors_erased: outcome.sectors_erased,
            sectors_skipped: outcome.sectors_skipped,
            verified: outcome.verified,
            elapsed_ms: started.elapsed().as_millis() as u64,
            in_ram: false,
            entry: None,
            reset_skipped,
        })
    }

    /// Loads an image that lies entirely in RAM, for chips without a flash driver: halts
    /// every core, writes and (if asked) verifies the segments, then, unless
    /// `reset_after` is `None`, points core 0 at the image's vector table (the lowest
    /// segment) and either lets it run (`Run`) or leaves it halted on the first
    /// instruction (`Halt`). No reset happens: it would lose the program, and on some
    /// chips (such as the STM32N6) it also closes debug access.
    fn load_into_ram(
        &mut self,
        segments: &[(u32, &[u8])],
        options: &FlashOptions,
        progress: Option<&tokio::sync::mpsc::UnboundedSender<FlashProgress>>,
        started: Instant,
    ) -> Result<FlashReport> {
        if options.reset_after == Some(ResetKind::Hold) {
            return Err(Error::InvalidArgument(
                "holding the chip in reset would lose an image loaded into RAM".into(),
            ));
        }
        for index in 0..self.cores.len() {
            self.halt(CoreId(index as u8))?;
        }
        let total: u64 = segments.iter().map(|(_, d)| d.len() as u64).sum();
        let report = |phase, done| {
            if let Some(tx) = progress {
                let _ = tx.send(FlashProgress { phase, done, total });
            }
        };
        let mut done = 0;
        for &(address, data) in segments {
            let result = self
                .target
                .memory()
                .and_then(|mut m| m.write_bytes(u64::from(address), data));
            result.map_err(|e| self.fail(e, u64::from(address), data.len() as u64))?;
            done += data.len() as u64;
            report(FlashPhase::Program, done);
        }
        self.drop_overwritten_soft_breakpoints();
        if options.verify {
            let mut checked = 0;
            for &(address, data) in segments {
                let back = self.read_memory(u64::from(address), data.len())?;
                if let Some(at) = back.iter().zip(data).position(|(a, b)| a != b) {
                    return Err(Error::Flash(format!(
                        "verify failed: RAM at {:#x} reads {:#04x} where the image has {:#04x}",
                        u64::from(address) + at as u64,
                        back[at],
                        data[at]
                    )));
                }
                checked += data.len() as u64;
                report(FlashPhase::Verify, checked);
            }
        }
        let entry = match options.reset_after {
            Some(kind @ (ResetKind::Run | ResetKind::Halt)) => {
                let entry = self.point_at_ram_image(segments)?;
                self.ram_image = segments.iter().map(|&(address, _)| address).min();
                if kind == ResetKind::Run {
                    self.resume(CoreId(0))?;
                }
                Some(entry)
            }
            _ => None,
        };
        Ok(FlashReport {
            bytes_programmed: total,
            sectors_erased: 0,
            sectors_skipped: 0,
            verified: options.verify,
            elapsed_ms: started.elapsed().as_millis() as u64,
            in_ram: true,
            entry,
            reset_skipped: false,
        })
    }

    /// Sets up halted core 0 to start the RAM image whose vector table is at the lowest
    /// segment's address, as a reset into it would: `VTOR` points at the table, `MSP` and
    /// `PC` come from its first two words, `xPSR` holds only the Thumb bit, `LR` its reset
    /// value and `CONTROL` zero (privileged, main stack). Returns the entry address.
    fn point_at_ram_image(&mut self, segments: &[(u32, &[u8])]) -> Result<u64> {
        let &(table, data) = segments
            .iter()
            .min_by_key(|(address, _)| *address)
            .ok_or_else(|| Error::Image("the image is empty".into()))?;
        let word = |i: usize| {
            data.get(4 * i..4 * i + 4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        };
        let (Some(stack), Some(reset)) = (word(0), word(1)) else {
            return Err(Error::Image(format!(
                "the image at {table:#x} is too short to start with a vector table"
            )));
        };
        let entry = reset & !1;
        let inside = |address: u32| {
            segments.iter().any(|&(start, d)| {
                address >= start && u64::from(address) < u64::from(start) + d.len() as u64
            })
        };
        if reset & 1 == 0 || !inside(entry) {
            return Err(Error::Image(format!(
                "the image at {table:#x} does not start with a vector table: its reset vector \
                 {reset:#x} is not a Thumb address inside the image"
            )));
        }
        let description = self.target.description();
        let stack_in_ram = description.memory.iter().any(|r| {
            r.kind == MemoryKind::Ram && u64::from(stack) > r.start && u64::from(stack) <= r.end()
        });
        if !stack_in_ram {
            return Err(Error::Image(format!(
                "the image at {table:#x} does not start with a vector table: its initial \
                 stack pointer {stack:#x} is not in RAM"
            )));
        }
        self.start_from_table(table, stack, entry)?;
        Ok(u64::from(entry))
    }

    /// Points halted core 0 at the program whose vector table is at `table`, as a reset
    /// into it would: `VTOR` at the table, `MSP` and `PC` from it, `xPSR` holding only the
    /// Thumb bit, `LR` its reset value and `CONTROL` zero (privileged, main stack).
    fn start_from_table(&mut self, table: u32, stack: u32, entry: u32) -> Result<()> {
        let result = self
            .target
            .memory()
            .and_then(|mut m| m.write_u32(u64::from(cortex_m::regs::VTOR), table));
        result.map_err(|e| self.fail(e, u64::from(cortex_m::regs::VTOR), 4))?;
        let core = CoreId(0);
        self.write_register(core, Register::Arm(CoreRegister::Control), 0)?;
        self.write_register(core, Register::Arm(CoreRegister::Msp), u64::from(stack))?;
        self.write_register(core, Register::Arm(CoreRegister::Lr), 0xFFFF_FFFF)?;
        self.write_register(core, Register::Arm(CoreRegister::Xpsr), 1 << 24)?;
        self.write_register(core, Register::Arm(CoreRegister::Pc), u64::from(entry))?;
        Ok(())
    }

    // Faults.

    pub fn diagnose_fault(&mut self, core: CoreId) -> Result<FaultReport> {
        let index = self.core_index(core)?;
        let locked_up = self.cores[index].run == RunState::LockedUp;
        if !locked_up {
            self.require_halted(index)?;
        }
        let arch = self.target.description().cores[index].arch;
        let state = self.with_core(index, |c| {
            if locked_up {
                // Registers can only be read in debug state.
                c.halt()?;
            }
            fault::read_fault(c, arch)
        })?;
        if locked_up {
            self.on_halted(index, Some(HaltReason::Lockup), false)?;
            self.publish();
        }
        Ok(fault_report(core, locked_up, &state))
    }
}

/// The Cortex-M register `reg` names.
fn arm_register(reg: Register) -> Result<CoreRegister> {
    reg.arm()
        .ok_or_else(|| Error::InvalidArgument(format!("`{reg}` is not a Cortex-M register")))
}

fn fault_kind(kind: fault::FaultKind) -> FaultKind {
    match kind {
        fault::FaultKind::HardFault => FaultKind::HardFault,
        fault::FaultKind::MemManage => FaultKind::MemManage,
        fault::FaultKind::BusFault => FaultKind::BusFault,
        fault::FaultKind::UsageFault => FaultKind::UsageFault,
        fault::FaultKind::SecureFault => FaultKind::SecureFault,
    }
}

fn fault_report(core: CoreId, locked_up: bool, state: &fault::FaultState) -> FaultReport {
    let regs = &state.registers;
    let causes: Vec<FaultCause> = regs
        .causes()
        .iter()
        .map(|c| FaultCause {
            register: c.register.into(),
            name: c.name.into(),
            description: c.description.into(),
        })
        .collect();
    let frame = state.frame.map(|f| ExceptionFrame {
        address: u64::from(f.address),
        stack: match f.stack {
            fault::StackKind::Main => StackKind::Main,
            fault::StackKind::Process => StackKind::Process,
        },
        r0: f.r0_r3[0],
        r1: f.r0_r3[1],
        r2: f.r0_r3[2],
        r3: f.r0_r3[3],
        r12: f.r12,
        lr: f.lr,
        pc: f.pc,
        xpsr: f.xpsr,
        fp_context: f.fp_context,
        sp_before: u64::from(f.sp_before),
    });
    let summary = summarize(state, locked_up, &causes, frame.as_ref());
    FaultReport {
        core,
        exception: state.exception,
        fault: state.kind.map(fault_kind),
        locked_up,
        causes,
        registers: FaultRegisters {
            cfsr: regs.cfsr,
            hfsr: regs.hfsr,
            mmfar: regs.mem_manage_address().map(u64::from),
            bfar: regs.bus_fault_address().map(u64::from),
            sfsr: regs.sfsr,
            sfar: regs.secure_fault_address().map(u64::from),
        },
        exc_return: state.exc_return,
        frame,
        summary,
    }
}

/// One plain sentence: what faulted, why and where.
fn summarize(
    state: &fault::FaultState,
    locked_up: bool,
    causes: &[FaultCause],
    frame: Option<&ExceptionFrame>,
) -> String {
    let what = match (state.kind, locked_up) {
        (_, true) => "The core is locked up".to_owned(),
        (Some(kind), false) => format!("{} in progress", kind.as_str()),
        (None, false) if state.exception == 0 => {
            return if causes.is_empty() {
                "No fault: the core is in Thread mode and no fault status bits are set.".into()
            } else {
                format!(
                    "No fault handler is active, but fault status bits are set from an earlier fault: {}.",
                    causes
                        .iter()
                        .map(|c| c.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
        }
        (None, false) => {
            return format!(
                "No fault: the core is handling exception {}.",
                state.exception
            );
        }
    };
    // The most specific cause is the last one listed (HardFault's FORCED comes first).
    let why = causes
        .iter()
        .rev()
        .find(|c| c.name != "FORCED")
        .or(causes.first())
        .map(|c| format!(": {} ({})", c.description, c.name))
        .unwrap_or_default();
    let address = state
        .registers
        .bus_fault_address()
        .or(state.registers.mem_manage_address())
        .map(|a| format!(", accessing {a:#010x}"))
        .unwrap_or_default();
    let at = frame
        .map(|f| format!(" at PC {:#010x}", f.pc))
        .unwrap_or_default();
    format!("{what}{why}{at}{address}.")
}
