//! The worker of a session on a RISC-V target: run control, registers, memory and
//! triggers of the harts behind a Debug Module, through [`dseg_core::riscv`].
//!
//! Each hart is a core of the session. Breakpoints and watchpoints use the hart's
//! triggers, which only a halted hart can change, so setting or clearing one on a running
//! hart halts it for the moment that takes. Memory goes through System Bus Access where
//! the Debug Module has it, and otherwise through the program buffer of a halted hart.
//!
//! A hart can be unavailable: powered down or held in reset. The session carries on with
//! the others and prepares that one when it becomes available. A hart that was reset or
//! unavailable has lost its triggers, so they are set again as soon as a poll sees it;
//! code that runs before then goes past its breakpoints.

use std::sync::Arc;
use std::time::Duration;

use dseg_core::Probe;
use dseg_core::memory::MemoryAccess;
use dseg_core::riscv::dmi::JtagDtm;
use dseg_core::riscv::regs::csr;
use dseg_core::riscv::{self as rv, DebugModule, HaltCause, Trigger, TriggerKind};
use tokio::sync::broadcast;

use crate::contact::{self, Contact};
use crate::error::{Error, Result};
use crate::image::FlashImage;
use crate::types::*;
use crate::worker::{AttachSetup, BoxProbe, Shared};

/// A Debug Module reached through a JTAG DTM on a probe the worker owns.
pub(crate) type RiscvDebug = DebugModule<JtagDtm<BoxProbe>>;

/// What the session uses a trigger for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum TriggerUse {
    Breakpoint(u64),
    Watchpoint(Watchpoint),
}

impl TriggerUse {
    fn trigger(&self) -> Trigger {
        match *self {
            TriggerUse::Breakpoint(address) => Trigger {
                kind: TriggerKind::Execute,
                address,
                len: 1,
            },
            TriggerUse::Watchpoint(w) => Trigger {
                kind: match w.kind {
                    WatchKind::Read => TriggerKind::Load,
                    WatchKind::Write => TriggerKind::Store,
                    WatchKind::ReadWrite => TriggerKind::Access,
                },
                address: w.address,
                len: u64::from(w.len),
            },
        }
    }
}

/// What the worker knows about one hart between polls.
#[derive(Clone, Debug)]
struct HartTrack {
    run: RunState,
    reason: Option<HaltReason>,
    pc: Option<u64>,
    /// The next halt is the end of a single step.
    stepping: bool,
    /// The hart has been available since the session opened, so that its width, ISA and
    /// number of triggers are known.
    prepared: bool,
    /// The hart itself has the triggers below, and halts on `ebreak`.
    armed: bool,
    /// What each trigger is set to, or will be once the hart is armed.
    triggers: Vec<Option<TriggerUse>>,
}

/// Everything the worker thread of a RISC-V session owns.
pub(crate) struct RiscvContext {
    dm: RiscvDebug,
    info: TargetInfo,
    session: SessionId,
    shared: Arc<Shared>,
    events: broadcast::Sender<Event>,
    harts: Vec<HartTrack>,
    lost: Option<String>,
    contact: Contact,
    held_in_reset: bool,
    leave_halted: bool,
}

impl std::fmt::Debug for RiscvContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RiscvContext")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

/// The ISA string `misa` describes, such as `RV32IMAC`, in the order the ISA manual
/// writes extensions.
fn isa_string(xlen: u8, misa: u64) -> String {
    let mut isa = format!("RV{xlen}");
    for letter in "IEMAFDQLCBKJTPVH".chars() {
        if misa >> (letter as u8 - b'A') & 1 != 0 {
            isa.push(letter);
        }
    }
    isa
}

/// The registers every hart has: `x0` to `x31` and `pc`.
fn core_registers() -> Vec<Register> {
    rv::Register::core()
        .into_iter()
        .map(Register::RiscV)
        .collect()
}

/// The RISC-V register `reg` names.
fn riscv_register(reg: Register) -> Result<rv::Register> {
    reg.riscv()
        .ok_or_else(|| Error::InvalidArgument(format!("`{reg}` is not a RISC-V register")))
}

impl RiscvContext {
    pub fn new(
        dm: RiscvDebug,
        info: TargetInfo,
        session: SessionId,
        shared: Arc<Shared>,
        events: broadcast::Sender<Event>,
    ) -> Self {
        let harts = info
            .cores
            .iter()
            .map(|_| HartTrack {
                run: RunState::Unknown,
                reason: None,
                pc: None,
                stepping: false,
                prepared: false,
                armed: false,
                triggers: Vec::new(),
            })
            .collect();
        Self {
            dm,
            info,
            session,
            shared,
            events,
            harts,
            lost: None,
            contact: Contact::default(),
            held_in_reset: false,
            leave_halted: false,
        }
    }

    /// Prepares every hart that is available (see [`prepare`](Self::prepare)) and reads the
    /// initial state. Harts halted before the session stay halted.
    pub fn setup(&mut self, setup: &AttachSetup) -> Result<()> {
        if setup.out_of_reset {
            return Err(Error::Unsupported(
                "connecting to a RISC-V target under reset; open the session without it, then \
                 reset with a halt"
                    .into(),
            ));
        }
        self.leave_halted = setup.leave_halted;
        for index in 0..self.harts.len() {
            self.prepare(index, setup.halt)?;
        }
        let Some(known) = self.harts.iter().position(|h| h.prepared) else {
            return Err(Error::NoTarget(
                "the chip's Debug Module answers, but every hart is powered down or held in reset"
                    .into(),
            ));
        };
        // Clients get the description now and keep it, so a hart that can't be asked is
        // described like one that could, as far as harts of one chip are usually alike.
        let alike = self.info.cores[known].clone();
        for (track, core) in self.harts.iter().zip(&mut self.info.cores) {
            if !track.prepared {
                core.arch = alike.arch.clone();
                core.breakpoints = alike.breakpoints;
                core.watchpoints = alike.watchpoints;
                core.registers = core_registers();
            }
        }
        if self.info.chip.is_empty() {
            self.info.chip = format!("{} (unknown chip)", alike.core_type);
        }
        for index in 0..self.harts.len() {
            let known = setup.halt.then_some(HaltReason::Request);
            self.observe(index, known, false)?;
        }
        self.publish();
        Ok(())
    }

    /// Reads the width, ISA and triggers of hart `index`, clears stale triggers and makes
    /// `ebreak` halt it. A running hart is halted for the moment that takes, or for good
    /// with `keep_halted`. An unavailable hart is left for later.
    fn prepare(&mut self, index: usize, keep_halted: bool) -> Result<()> {
        let found = self.with_hart(index, |dm| {
            let status = dm.status()?;
            if status.unavailable {
                return Ok(None);
            }
            if status.have_reset {
                dm.acknowledge_reset()?;
            }
            let ask = |dm: &mut RiscvDebug| {
                let xlen = dm.xlen()?;
                // misa may read 0, or not exist: it then says nothing about extensions.
                let misa = dm.read_csr(csr::MISA).unwrap_or(0);
                let triggers = dm.trigger_count()?;
                for slot in 0..triggers {
                    dm.clear_trigger(slot)?;
                }
                dm.set_ebreak_halts(true)?;
                Ok(Some((xlen, misa, triggers)))
            };
            if status.halted {
                return ask(dm);
            }
            dm.halt()?;
            let found = ask(dm);
            if keep_halted {
                return found;
            }
            let resumed = dm.resume();
            found.and_then(|f| resumed.map(|()| f))
        })?;
        let Some((xlen, misa, triggers)) = found else {
            return Ok(());
        };
        let has_fpu = misa & ((1 << 5) | (1 << 3)) != 0;
        let mut registers = core_registers();
        if has_fpu {
            registers.extend((0..32).map(|n| Register::RiscV(rv::Register::Fpr(n))));
        }
        let core = &mut self.info.cores[index];
        core.core_type = isa_string(xlen, misa);
        core.arch = format!("rv{xlen}");
        core.has_fpu = has_fpu;
        core.breakpoints = triggers.min(255) as u8;
        core.watchpoints = core.breakpoints;
        core.registers = registers;
        let track = &mut self.harts[index];
        track.triggers = vec![None; triggers];
        track.prepared = true;
        track.armed = true;
        Ok(())
    }

    /// The attached chip.
    pub fn info(&self) -> &TargetInfo {
        &self.info
    }

    /// Whether an earlier transfer lost the probe.
    pub fn is_lost(&self) -> bool {
        self.lost.is_some()
    }

    /// Whether no hart is known to run code, so that polling can slow down.
    pub fn is_quiet(&self) -> bool {
        self.held_in_reset
            || self.contact.is_lost()
            || self.harts.iter().all(|h| h.run == RunState::Halted)
    }

    /// Marks the session closed and says so, once the worker has let the target go.
    pub fn finish(&mut self) {
        self.mark_detached();
        self.emit(EventKind::SessionClosed);
    }

    /// Whether closing the session leaves halted harts halted.
    pub fn set_leave_halted(&mut self, leave: bool) {
        self.leave_halted = leave;
    }

    /// Hands the target back to its firmware and closes the probe: releases a reset held
    /// by the session, clears the triggers the session set, stops `ebreak` halting the
    /// harts (which would freeze a board with no debugger attached), and lets halted harts
    /// run unless the session was opened to leave them halted. One halted at an `ebreak` in
    /// the firmware runs past it, since without a debugger it would raise an exception.
    /// Changing the triggers and `dcsr` needs each hart halted for a moment. Best effort.
    pub fn detach(&mut self) {
        if std::mem::take(&mut self.held_in_reset) {
            let _ = self.dm.dmi().chain().probe().set_reset(false);
            std::thread::sleep(Duration::from_millis(10));
        }
        for index in 0..self.harts.len() {
            let used: Vec<usize> = self.harts[index]
                .triggers
                .iter()
                .enumerate()
                .filter_map(|(slot, u)| u.map(|_| slot))
                .collect();
            let leave_halted = self.leave_halted;
            let _ = self.dm.select_hart(index as u32).and_then(|()| {
                let status = self.dm.status()?;
                if status.unavailable {
                    return Ok(());
                }
                if !status.halted {
                    self.dm.halt()?;
                }
                for &slot in &used {
                    self.dm.clear_trigger(slot)?;
                }
                self.dm.set_ebreak_halts(false)?;
                if status.halted {
                    if leave_halted {
                        return Ok(());
                    }
                    let pc = self.dm.read_register(rv::Register::Pc)?;
                    self.dm.skip_ebreak(pc)?;
                }
                self.dm.resume()
            });
        }
        let _ = self.dm.dmi().chain().probe().disconnect();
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

    /// Converts a chip-layer error, noting a lost probe.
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

    /// Converts the error of a memory access of `len` bytes at `address`.
    fn fail(&mut self, e: dseg_core::Error, address: u64, len: u64) -> Error {
        match e {
            dseg_core::Error::MemoryFault { .. } => Error::MemoryFault { address, len },
            other => self.convert(other),
        }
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

    /// Copies the tracked hart states into the shared snapshot.
    fn publish(&self) {
        let mut state = self.shared.state.write().unwrap_or_else(|p| p.into_inner());
        state.cores = (0..self.harts.len()).map(|i| self.core_state(i)).collect();
        state.attached = self.lost.is_none();
        state.updated_us = now_us();
    }

    pub fn snapshot(&self) -> SessionState {
        self.shared
            .state
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn core_index(&self, core: CoreId) -> Result<usize> {
        let index = usize::from(core.0);
        if index < self.harts.len() {
            Ok(index)
        } else {
            Err(Error::CoreNotFound(core))
        }
    }

    fn require_halted(&self, index: usize) -> Result<()> {
        match self.harts[index].run {
            RunState::Halted => Ok(()),
            RunState::Unreachable => Err(contact::unreachable()),
            _ => Err(Error::NotHalted(CoreId(index as u8))),
        }
    }

    fn core_state(&self, index: usize) -> CoreState {
        let h = &self.harts[index];
        CoreState {
            id: CoreId(index as u8),
            run: h.run,
            halt_reason: h.reason,
            pc: h.pc,
        }
    }

    /// Runs `f` with hart `index` selected.
    fn with_hart<R>(
        &mut self,
        index: usize,
        f: impl FnOnce(&mut RiscvDebug) -> dseg_core::Result<R>,
    ) -> Result<R> {
        self.check_alive()?;
        let result = if self.dm.selected_hart() == index as u32 {
            f(&mut self.dm)
        } else {
            self.dm
                .select_hart(index as u32)
                .and_then(|()| f(&mut self.dm))
        };
        result.map_err(|e| self.convert(e))
    }

    /// Fails if hart `index` is unavailable. A hart that has become available since the
    /// last poll is prepared.
    fn require_available(&mut self, index: usize) -> Result<()> {
        if self.with_hart(index, |dm| dm.status())?.unavailable {
            return Err(Error::NoTarget(format!(
                "{} is powered down or held in reset",
                self.info.cores[index].name
            )));
        }
        if !self.harts[index].armed {
            self.rearm(index)?;
        }
        Ok(())
    }

    /// Runs `f` with hart `index` selected and halted: a running hart is halted for it
    /// and let run again afterwards, without that showing as a halt.
    fn with_hart_halted<R>(
        &mut self,
        index: usize,
        f: impl FnOnce(&mut RiscvDebug) -> dseg_core::Result<R>,
    ) -> Result<R> {
        let halted = self.harts[index].run == RunState::Halted;
        self.with_hart(index, |dm| {
            if halted {
                return f(dm);
            }
            dm.halt()?;
            let result = f(dm);
            let resumed = dm.resume();
            result.and_then(|r| resumed.map(|()| r))
        })
    }

    /// Reads every hart's status and turns changes into events.
    pub fn poll(&mut self) -> Result<()> {
        self.check_alive()?;
        if self.held_in_reset {
            return self.poll_in_reset();
        }
        let observed = if self.contact.is_lost() {
            self.recover()
        } else {
            (0..self.harts.len())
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
                for track in &mut self.harts {
                    track.run = RunState::Unreachable;
                    track.reason = None;
                    track.pc = None;
                    track.stepping = false;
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

    /// Connects again to a target that stopped answering, sets up the harts that lost
    /// their debug state with their power, reads their states and says what changed.
    fn recover(&mut self) -> Result<()> {
        let kept = self.dm.reconnect().map_err(|e| self.convert(e))?;
        let before: Vec<RunState> = self.harts.iter().map(|h| h.run).collect();
        let mut was_reset = false;
        for index in 0..self.harts.len() {
            let reset = self.with_hart(index, |dm| dm.status())?.have_reset || !kept;
            if reset {
                was_reset = true;
                let track = &mut self.harts[index];
                track.run = RunState::Unknown;
                track.armed = false;
                track.stepping = false;
            }
            self.observe(index, None, false)?;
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

    /// Checks that the probe still answers while it holds the target in reset. The harts do
    /// nothing until they are let go, and the Debug Module may be in reset with them.
    fn poll_in_reset(&mut self) -> Result<()> {
        let read = self.dm.dmi().dtmcs();
        match read.map_err(|e| self.convert(e)) {
            Err(e @ Error::ProbeLost(_)) => Err(e),
            _ => Ok(()),
        }
    }

    /// Reads one hart's status and updates its track. `known` is the halt reason when
    /// the caller already knows it; `notify` emits events for changes.
    fn observe(&mut self, index: usize, known: Option<HaltReason>, notify: bool) -> Result<()> {
        let mut status = self.with_hart(index, |dm| dm.status())?;
        let was_reset = status.have_reset;
        if was_reset || status.unavailable {
            self.harts[index].armed = false;
        }
        if was_reset {
            self.with_hart(index, |dm| dm.acknowledge_reset())?;
            if notify {
                self.emit(EventKind::Reset { kind: None });
            }
        }
        if !self.harts[index].armed && !status.unavailable {
            // This can fail while the chip is still starting. The hart then stays
            // unarmed, and the next poll tries again.
            if let Err(e) = self.rearm(index)
                && self.is_lost()
            {
                return Err(e);
            }
            status = self.with_hart(index, |dm| dm.status())?;
        }
        let before = self.harts[index].run;
        if status.halted {
            if before != RunState::Halted || known.is_some() || was_reset {
                self.on_halted(index, known, notify)?;
            }
            return Ok(());
        }
        let track = &mut self.harts[index];
        track.run = if status.running {
            RunState::Running
        } else {
            RunState::Unknown
        };
        track.reason = None;
        track.pc = None;
        if notify && before == RunState::Halted {
            self.emit(EventKind::Resumed {
                core: CoreId(index as u8),
            });
        }
        Ok(())
    }

    /// Records that hart `index` is halted: works out why, reads PC and emits the event.
    fn on_halted(&mut self, index: usize, known: Option<HaltReason>, notify: bool) -> Result<()> {
        let stepping = std::mem::take(&mut self.harts[index].stepping);
        let (cause, pc) = self.with_hart(index, |dm| {
            Ok((dm.halt_cause()?, dm.read_register(rv::Register::Pc)?))
        })?;
        let reason = match known {
            Some(reason) => reason,
            None if stepping => HaltReason::Step,
            None => match cause {
                HaltCause::Ebreak => HaltReason::Breakpoint { address: pc },
                HaltCause::Trigger => self.trigger_reason(index, pc),
                HaltCause::HaltRequest => HaltReason::Request,
                HaltCause::Step => HaltReason::Step,
                HaltCause::ResetHaltRequest => HaltReason::ResetCatch,
                HaltCause::Group => HaltReason::External,
                HaltCause::Other(_) => HaltReason::Unknown,
            },
        };
        let track = &mut self.harts[index];
        track.run = RunState::Halted;
        track.reason = Some(reason);
        track.pc = Some(pc);
        if notify {
            self.emit(EventKind::Halted {
                core: CoreId(index as u8),
                reason,
                pc: Some(pc),
            });
        }
        Ok(())
    }

    /// Why a trigger halted hart `index` at `pc`: a breakpoint there, or else a
    /// watchpoint, named when only one is set.
    fn trigger_reason(&self, index: usize, pc: u64) -> HaltReason {
        let uses = &self.harts[index].triggers;
        if uses.contains(&Some(TriggerUse::Breakpoint(pc))) {
            return HaltReason::Breakpoint { address: pc };
        }
        let mut watched = uses.iter().filter_map(|u| match u {
            Some(TriggerUse::Watchpoint(w)) => Some(w.address),
            _ => None,
        });
        match (watched.next(), watched.next()) {
            (Some(address), None) => HaltReason::Watchpoint {
                address: Some(address),
            },
            (Some(_), Some(_)) => HaltReason::Watchpoint { address: None },
            _ => HaltReason::Unknown,
        }
    }

    // Run control.

    pub fn halt(&mut self, core: CoreId) -> Result<CoreState> {
        let index = self.core_index(core)?;
        if self.harts[index].run == RunState::Halted {
            return Ok(self.core_state(index));
        }
        if self.held_in_reset {
            return Err(Error::InvalidArgument(
                "the target is held in reset; reset it with a halt to stop it on its first \
                 instruction"
                    .into(),
            ));
        }
        self.require_available(index)?;
        self.with_hart(index, |dm| dm.halt())?;
        self.on_halted(index, Some(HaltReason::Request), true)?;
        self.publish();
        Ok(self.core_state(index))
    }

    /// Lets a hart run. While the session holds the target in reset, lets go of the reset,
    /// after which every hart runs.
    pub fn resume(&mut self, core: CoreId) -> Result<CoreState> {
        let index = self.core_index(core)?;
        self.check_alive()?;
        if self.held_in_reset {
            self.reset(ResetKind::Run, None)?;
            return Ok(self.core_state(index));
        }
        if self.harts[index].run == RunState::Halted {
            self.step_over_breakpoint(index)?;
        }
        self.with_hart(index, |dm| dm.resume())?;
        let track = &mut self.harts[index];
        let was = track.run;
        track.run = RunState::Running;
        track.reason = None;
        track.pc = None;
        if was != RunState::Running {
            self.emit(EventKind::Resumed { core });
        }
        // The hart may halt again at once (a breakpoint at the next instruction).
        self.observe(index, None, true)?;
        self.publish();
        Ok(self.core_state(index))
    }

    pub fn step(&mut self, core: CoreId) -> Result<CoreState> {
        let index = self.core_index(core)?;
        self.require_halted(index)?;
        if !self.step_over_breakpoint(index)? {
            self.with_hart(index, |dm| dm.step())?;
        }
        self.on_halted(index, Some(HaltReason::Step), true)?;
        self.publish();
        Ok(self.core_state(index))
    }

    /// Gets past what halted hart `index`, so that resuming or stepping does not stop at
    /// it again, and returns whether that took the hart one instruction on. A breakpoint
    /// at PC, and after a watchpoint hit every watchpoint, is stepped over with its
    /// trigger off. PC moves past an `ebreak` in the firmware itself (see
    /// [`DebugModule::skip_ebreak`]).
    fn step_over_breakpoint(&mut self, index: usize) -> Result<bool> {
        let Some(pc) = self.harts[index].pc else {
            return Ok(false);
        };
        let after_watchpoint = matches!(
            self.harts[index].reason,
            Some(HaltReason::Watchpoint { .. })
        );
        let lifted: Vec<(usize, TriggerUse)> = self.harts[index]
            .triggers
            .iter()
            .enumerate()
            .filter_map(|(slot, u)| match *u {
                Some(TriggerUse::Breakpoint(address)) if address == pc => {
                    Some((slot, TriggerUse::Breakpoint(address)))
                }
                Some(w @ TriggerUse::Watchpoint(_)) if after_watchpoint => Some((slot, w)),
                _ => None,
            })
            .collect();
        if !lifted.is_empty() {
            self.with_hart(index, |dm| {
                for (slot, _) in &lifted {
                    dm.clear_trigger(*slot)?;
                }
                let stepped = dm.step();
                for (slot, u) in &lifted {
                    dm.set_trigger(*slot, &u.trigger())?;
                }
                stepped
            })?;
            return Ok(true);
        }
        self.with_hart(index, |dm| dm.skip_ebreak(pc))
    }

    /// Resets the target. `Hold` drives the reset line. `Run` and `Halt` reset through
    /// the Debug Module (`ndmreset`), always halting first so that triggers and `ebreak`
    /// halting, which a reset clears, are set again before any code runs; `Run` then lets
    /// every hart go.
    pub fn reset(&mut self, kind: ResetKind, vector_table: Option<u64>) -> Result<ResetReport> {
        self.check_alive()?;
        if vector_table.is_some() {
            return Err(Error::Unsupported(
                "starting from a vector table, which is for Cortex-M chips that cannot be reset"
                    .into(),
            ));
        }
        match kind {
            ResetKind::Hold => {
                let held = self.dm.dmi().chain().probe().set_reset(true);
                held.map_err(|e| self.convert(e))?;
                self.held_in_reset = true;
                // A hart that was unavailable before stays unknown.
                for track in self.harts.iter_mut().filter(|h| h.run != RunState::Unknown) {
                    track.run = RunState::InReset;
                    track.reason = None;
                    track.pc = None;
                }
            }
            ResetKind::Run | ResetKind::Halt => {
                if std::mem::take(&mut self.held_in_reset) {
                    let released = self.dm.dmi().chain().probe().set_reset(false);
                    released.map_err(|e| self.convert(e))?;
                    std::thread::sleep(Duration::from_millis(10));
                }
                // The wait for the reset to end goes by one hart, which must be one that
                // comes out of it.
                let lead = self
                    .harts
                    .iter()
                    .position(|h| h.run != RunState::Unknown)
                    .or_else(|| self.harts.iter().position(|h| h.prepared))
                    .unwrap_or(0);
                self.with_hart(lead, |dm| dm.reset(true))?;
                for index in 0..self.harts.len() {
                    self.rearm(index)?;
                }
                if kind == ResetKind::Run {
                    for index in 0..self.harts.len() {
                        self.with_hart(index, |dm| dm.resume())?;
                    }
                }
            }
        }
        self.emit(EventKind::Reset { kind: Some(kind) });
        if kind != ResetKind::Hold {
            for index in 0..self.harts.len() {
                let known = (kind == ResetKind::Halt).then_some(HaltReason::ResetCatch);
                self.harts[index].run = RunState::Unknown;
                self.observe(index, known, true)?;
            }
        }
        self.publish();
        Ok(ResetReport {
            state: self.snapshot(),
            restarted_from: None,
        })
    }

    /// Sets the triggers and `ebreak` halting of hart `index` again after it was reset or
    /// unavailable, halting it for a moment if it runs, and acknowledges a reset. A hart
    /// the session has not seen available before is prepared instead, and one that is
    /// unavailable stays unarmed.
    fn rearm(&mut self, index: usize) -> Result<()> {
        if !self.harts[index].prepared {
            return self.prepare(index, false);
        }
        self.harts[index].armed = false;
        let uses = self.harts[index].triggers.clone();
        let armed = self.with_hart(index, |dm| {
            let status = dm.status()?;
            if status.have_reset {
                dm.acknowledge_reset()?;
            }
            if status.unavailable {
                return Ok(false);
            }
            let set = |dm: &mut RiscvDebug| {
                dm.set_ebreak_halts(true)?;
                for (slot, u) in uses.iter().enumerate() {
                    match u {
                        Some(u) => dm.set_trigger(slot, &u.trigger())?,
                        None => dm.clear_trigger(slot)?,
                    }
                }
                Ok(true)
            };
            if status.halted {
                return set(dm);
            }
            dm.halt()?;
            let result = set(dm);
            let resumed = dm.resume();
            result.and_then(|armed| resumed.map(|()| armed))
        })?;
        self.harts[index].armed = armed;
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
        let names = regs
            .iter()
            .map(|r| riscv_register(*r))
            .collect::<Result<Vec<_>>>()?;
        let values = self.with_hart(index, |dm| {
            names
                .iter()
                .map(|r| dm.read_register(*r))
                .collect::<dseg_core::Result<Vec<u64>>>()
        })?;
        Ok(regs
            .iter()
            .zip(values)
            .map(|(r, value)| RegisterValue {
                register: *r,
                value,
            })
            .collect())
    }

    pub fn write_register(&mut self, core: CoreId, reg: Register, value: u64) -> Result<()> {
        let index = self.core_index(core)?;
        self.require_halted(index)?;
        let name = riscv_register(reg)?;
        if self.info.cores[index].arch == "rv32" && value > u64::from(u32::MAX) {
            return Err(Error::InvalidArgument(format!(
                "{value:#x} does not fit a 32-bit register"
            )));
        }
        self.with_hart(index, |dm| dm.write_register(name, value))?;
        if name == rv::Register::Pc {
            self.harts[index].pc = Some(value);
            self.publish();
        }
        Ok(())
    }

    // Breakpoints and watchpoints.

    pub fn breakpoints(&self, core: CoreId) -> Result<Vec<Breakpoint>> {
        let index = self.core_index(core)?;
        Ok(self.harts[index]
            .triggers
            .iter()
            .enumerate()
            .filter_map(|(slot, u)| match u {
                Some(TriggerUse::Breakpoint(address)) => Some(Breakpoint {
                    address: *address,
                    comparator: Some(slot as u8),
                }),
                _ => None,
            })
            .collect())
    }

    pub fn watchpoints(&self, core: CoreId) -> Result<Vec<Watchpoint>> {
        let index = self.core_index(core)?;
        Ok(self.harts[index]
            .triggers
            .iter()
            .filter_map(|u| match u {
                Some(TriggerUse::Watchpoint(w)) => Some(*w),
                _ => None,
            })
            .collect())
    }

    /// A free trigger of hart `index`, for a `what`.
    fn free_trigger(&self, index: usize, what: &'static str) -> Result<usize> {
        let triggers = &self.harts[index].triggers;
        triggers
            .iter()
            .position(Option::is_none)
            .ok_or(Error::NoFreeComparator {
                core: CoreId(index as u8),
                what,
                total: triggers.len().min(255) as u8,
            })
    }

    /// Sets trigger `slot` of hart `index` to `using` and records it.
    fn arm(&mut self, index: usize, slot: usize, using: TriggerUse) -> Result<()> {
        let trigger = using.trigger();
        let result = self.with_hart_halted(index, |dm| dm.set_trigger(slot, &trigger));
        match result {
            Ok(()) => {
                self.harts[index].triggers[slot] = Some(using);
                Ok(())
            }
            Err(Error::InvalidArgument(_)) => Err(Error::InvalidArgument(
                "a RISC-V watchpoint covers 1 byte, or a power of two that its address is \
                 aligned to"
                    .into(),
            )),
            Err(e) => Err(e),
        }
    }

    /// Turns trigger `slot` of hart `index` off and forgets it. An unarmed hart is only
    /// given the triggers still recorded when it is armed.
    fn disarm(&mut self, index: usize, slot: usize) -> Result<()> {
        if self.harts[index].armed {
            self.with_hart_halted(index, |dm| dm.clear_trigger(slot))?;
        }
        self.harts[index].triggers[slot] = None;
        Ok(())
    }

    pub fn set_breakpoint(&mut self, core: CoreId, address: u64) -> Result<Breakpoint> {
        let index = self.core_index(core)?;
        if address & 1 != 0 {
            return Err(Error::InvalidArgument(
                "breakpoint addresses must be halfword aligned".into(),
            ));
        }
        let using = TriggerUse::Breakpoint(address);
        if let Some(slot) = self.harts[index]
            .triggers
            .iter()
            .position(|u| *u == Some(using))
        {
            return Ok(Breakpoint {
                address,
                comparator: Some(slot as u8),
            });
        }
        self.require_available(index)?;
        let slot = self.free_trigger(index, "breakpoint")?;
        self.arm(index, slot, using)?;
        Ok(Breakpoint {
            address,
            comparator: Some(slot as u8),
        })
    }

    pub fn clear_breakpoint(&mut self, core: CoreId, address: u64) -> Result<bool> {
        let index = self.core_index(core)?;
        let Some(slot) = self.harts[index]
            .triggers
            .iter()
            .position(|u| *u == Some(TriggerUse::Breakpoint(address)))
        else {
            return Ok(false);
        };
        self.disarm(index, slot)?;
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
        self.require_available(index)?;
        let slot = self.free_trigger(index, "watchpoint")?;
        let watchpoint = Watchpoint {
            address,
            len,
            kind,
            comparator: slot as u8,
        };
        self.arm(index, slot, TriggerUse::Watchpoint(watchpoint))?;
        Ok(watchpoint)
    }

    pub fn clear_watchpoint(&mut self, core: CoreId, address: u64) -> Result<bool> {
        let index = self.core_index(core)?;
        let Some(slot) = self.harts[index]
            .triggers
            .iter()
            .position(|u| matches!(u, Some(TriggerUse::Watchpoint(w)) if w.address == address))
        else {
            return Ok(false);
        };
        self.disarm(index, slot)?;
        Ok(true)
    }

    // Memory.

    /// Runs a memory access of `len` bytes at `address`: through System Bus Access with
    /// any hart selected, or else through the program buffer of a halted hart.
    fn with_memory<R>(
        &mut self,
        address: u64,
        len: u64,
        f: impl FnOnce(&mut RiscvDebug) -> dseg_core::Result<R>,
    ) -> Result<R> {
        self.check_alive()?;
        let index = if self.dm.has_system_bus() {
            self.dm.selected_hart() as usize
        } else {
            self.harts
                .iter()
                .position(|h| h.run == RunState::Halted)
                .ok_or(Error::NotHalted(CoreId(0)))?
        };
        let result = if self.dm.selected_hart() == index as u32 {
            f(&mut self.dm)
        } else {
            self.dm
                .select_hart(index as u32)
                .and_then(|()| f(&mut self.dm))
        };
        result.map_err(|e| self.fail(e, address, len))
    }

    pub fn read_memory(&mut self, address: u64, len: usize) -> Result<Vec<u8>> {
        let mut out = vec![0u8; len];
        self.with_memory(address, len as u64, |dm| dm.read_bytes(address, &mut out))?;
        Ok(out)
    }

    pub fn read_ranges(&mut self, ranges: &[(u64, usize)]) -> Result<Vec<Vec<u8>>> {
        ranges
            .iter()
            .map(|&(address, len)| self.read_memory(address, len))
            .collect()
    }

    pub fn read_words(&mut self, address: u64, count: usize) -> Result<Vec<u32>> {
        if !address.is_multiple_of(4) {
            return Err(Error::InvalidArgument(
                "word reads need a 4-byte aligned address".into(),
            ));
        }
        let mut out = vec![0u32; count];
        self.with_memory(address, 4 * count as u64, |dm| {
            dm.read_block_u32(address, &mut out)
        })?;
        Ok(out)
    }

    pub fn write_memory(
        &mut self,
        address: u64,
        data: &[u8],
        _allowed: Option<&GuardedRange>,
    ) -> Result<()> {
        // RISC-V targets have no guarded ranges: their memory maps are not known.
        self.with_memory(address, data.len() as u64, |dm| {
            dm.write_bytes(address, data)
        })
    }

    pub fn write_words(&mut self, address: u64, words: &[u32]) -> Result<()> {
        if !address.is_multiple_of(4) {
            return Err(Error::InvalidArgument(
                "word writes need a 4-byte aligned address".into(),
            ));
        }
        self.with_memory(address, 4 * words.len() as u64, |dm| {
            dm.write_block_u32(address, words)
        })
    }

    // What RISC-V sessions don't do yet.

    pub fn flash(
        &mut self,
        _image: &FlashImage,
        _options: &FlashOptions,
        _progress: Option<&tokio::sync::mpsc::UnboundedSender<FlashProgress>>,
    ) -> Result<FlashReport> {
        Err(Error::Unsupported(
            "flash programming on RISC-V targets; write RAM with memory writes and set pc \
             instead"
                .into(),
        ))
    }

    pub fn diagnose_fault(&mut self, _core: CoreId) -> Result<FaultReport> {
        Err(Error::Unsupported(
            "fault diagnosis on RISC-V harts; read the mcause, mepc and mtval registers instead"
                .into(),
        ))
    }
}
