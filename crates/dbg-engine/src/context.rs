//! What a session's worker thread owns, whatever the target's architecture: the job loop,
//! and each operation passed on to the Cortex-M or RISC-V worker.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use dbg_core::target::Target;
use tokio::sync::broadcast;

use crate::error::Result;
use crate::image::FlashImage;
use crate::riscv::{RiscvContext, RiscvDebug};
use crate::types::*;
use crate::worker::{ArmContext, AttachSetup, BoxProbe, Shared};

/// Work sent to the worker. It runs with exclusive use of the target.
pub(crate) type Job = Box<dyn FnOnce(&mut Context) + Send>;

/// An attached target, before its worker is set up.
pub(crate) enum Machine {
    /// Cortex-M cores behind an Arm debug port.
    Arm(Target<BoxProbe>),
    /// RISC-V harts behind a Debug Module.
    RiscV(RiscvDebug),
}

/// Everything the worker thread owns.
#[derive(Debug)]
pub(crate) enum Context {
    /// A Cortex-M target.
    Arm(ArmContext),
    /// A RISC-V target.
    RiscV(RiscvContext),
}

/// Runs `$body` with `$ctx` bound to whichever worker `$self` holds.
macro_rules! each {
    ($self:expr, $ctx:ident => $body:expr) => {
        match $self {
            Context::Arm($ctx) => $body,
            Context::RiscV($ctx) => $body,
        }
    };
}

impl Context {
    pub fn new(
        machine: Machine,
        info: TargetInfo,
        session: SessionId,
        shared: Arc<Shared>,
        events: broadcast::Sender<Event>,
    ) -> Self {
        match machine {
            Machine::Arm(target) => {
                Context::Arm(ArmContext::new(target, info, session, shared, events))
            }
            Machine::RiscV(dm) => {
                Context::RiscV(RiscvContext::new(dm, info, session, shared, events))
            }
        }
    }

    /// Prepares every core for debugging; see the workers' own `setup`.
    pub fn setup(&mut self, setup: &AttachSetup) -> Result<()> {
        each!(self, c => c.setup(setup))
    }

    /// The attached chip, as the session describes it. Complete once
    /// [`setup`](Self::setup) has run.
    pub fn info(&self) -> &TargetInfo {
        each!(self, c => c.info())
    }

    /// Runs jobs until every session handle is dropped or the session is closed, polling
    /// the cores in between.
    /// `poll_interval` of `None` turns background polling off: the cores are only read
    /// when a call asks, which keeps replayed sessions deterministic.
    pub fn run(mut self, jobs: Receiver<Job>, poll_interval: Option<Duration>) {
        let polling = poll_interval.is_some();
        let poll_interval = poll_interval.unwrap_or(Duration::from_secs(3600));
        let idle_interval = poll_interval.max(Duration::from_millis(100)) * 5;
        let mut last_poll = Instant::now();
        loop {
            let waiting = if self.is_lost() || !polling {
                Duration::from_secs(3600)
            } else if !self.all_halted() {
                poll_interval
            } else {
                idle_interval
            };
            // Poll on schedule even when jobs keep arriving (an RTT reader sends them
            // back to back), or halts would go unnoticed while clients are busy.
            match jobs.recv_timeout(waiting.saturating_sub(last_poll.elapsed())) {
                Ok(job) => job(&mut self),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if polling && !self.is_lost() && last_poll.elapsed() >= waiting {
                let _ = self.poll();
                last_poll = Instant::now();
            }
        }
        if !self.is_lost() {
            self.detach();
        }
        each!(&mut self, c => c.finish());
    }

    fn is_lost(&self) -> bool {
        each!(self, c => c.is_lost())
    }

    fn all_halted(&self) -> bool {
        each!(self, c => c.all_halted())
    }

    /// Hands the target back to its firmware and closes the probe. Best effort.
    pub fn detach(&mut self) {
        each!(self, c => c.detach())
    }

    /// Whether closing the session leaves halted cores halted.
    pub fn set_leave_halted(&mut self, leave: bool) {
        each!(self, c => c.set_leave_halted(leave))
    }

    /// Fails with the probe-lost error if an earlier transfer lost the probe.
    pub fn check_alive(&self) -> Result<()> {
        each!(self, c => c.check_alive())
    }

    /// Reads every core's status and turns changes into events.
    pub fn poll(&mut self) -> Result<()> {
        each!(self, c => c.poll())
    }

    pub fn snapshot(&self) -> SessionState {
        each!(self, c => c.snapshot())
    }

    pub fn halt(&mut self, core: CoreId) -> Result<CoreState> {
        each!(self, c => c.halt(core))
    }

    pub fn resume(&mut self, core: CoreId) -> Result<CoreState> {
        each!(self, c => c.resume(core))
    }

    pub fn step(&mut self, core: CoreId) -> Result<CoreState> {
        each!(self, c => c.step(core))
    }

    pub fn reset(&mut self, kind: ResetKind, vector_table: Option<u64>) -> Result<ResetReport> {
        each!(self, c => c.reset(kind, vector_table))
    }

    pub fn read_registers(
        &mut self,
        core: CoreId,
        regs: &[Register],
    ) -> Result<Vec<RegisterValue>> {
        each!(self, c => c.read_registers(core, regs))
    }

    pub fn write_register(&mut self, core: CoreId, reg: Register, value: u64) -> Result<()> {
        each!(self, c => c.write_register(core, reg, value))
    }

    pub fn breakpoints(&self, core: CoreId) -> Result<Vec<Breakpoint>> {
        each!(self, c => c.breakpoints(core))
    }

    pub fn set_breakpoint(&mut self, core: CoreId, address: u64) -> Result<Breakpoint> {
        each!(self, c => c.set_breakpoint(core, address))
    }

    pub fn clear_breakpoint(&mut self, core: CoreId, address: u64) -> Result<bool> {
        each!(self, c => c.clear_breakpoint(core, address))
    }

    pub fn set_watchpoint(
        &mut self,
        core: CoreId,
        address: u64,
        len: u32,
        kind: WatchKind,
    ) -> Result<Watchpoint> {
        each!(self, c => c.set_watchpoint(core, address, len, kind))
    }

    pub fn clear_watchpoint(&mut self, core: CoreId, address: u64) -> Result<bool> {
        each!(self, c => c.clear_watchpoint(core, address))
    }

    pub fn watchpoints(&self, core: CoreId) -> Result<Vec<Watchpoint>> {
        each!(self, c => c.watchpoints(core))
    }

    pub fn read_memory(&mut self, address: u64, len: usize) -> Result<Vec<u8>> {
        each!(self, c => c.read_memory(address, len))
    }

    pub fn read_ranges(&mut self, ranges: &[(u64, usize)]) -> Result<Vec<Vec<u8>>> {
        each!(self, c => c.read_ranges(ranges))
    }

    pub fn read_words(&mut self, address: u64, count: usize) -> Result<Vec<u32>> {
        each!(self, c => c.read_words(address, count))
    }

    pub fn write_memory(
        &mut self,
        address: u64,
        data: &[u8],
        allowed: Option<&GuardedRange>,
    ) -> Result<()> {
        each!(self, c => c.write_memory(address, data, allowed))
    }

    pub fn write_words(&mut self, address: u64, words: &[u32]) -> Result<()> {
        each!(self, c => c.write_words(address, words))
    }

    pub fn flash(
        &mut self,
        image: &FlashImage,
        options: &FlashOptions,
        progress: Option<&tokio::sync::mpsc::UnboundedSender<FlashProgress>>,
    ) -> Result<FlashReport> {
        each!(self, c => c.flash(image, options, progress))
    }

    pub fn diagnose_fault(&mut self, core: CoreId) -> Result<FaultReport> {
        each!(self, c => c.diagnose_fault(core))
    }
}
