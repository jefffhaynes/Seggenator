//! Sessions: shared, cloneable handles on an attached target.

use std::sync::mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use tokio::sync::{broadcast, oneshot};

use crate::context::{Context, Job};
use crate::engine::EngineInner;
use crate::error::{Error, Result};
use crate::image::FlashImage;
use crate::types::*;
use crate::worker::Shared;

/// An open session on a probe and the target behind it.
///
/// A `Session` is a cheap handle: clone it freely and use it from any task or thread.
/// Every clone talks to the same worker thread, which owns the probe and runs calls one at
/// a time in the order they arrive. Calls that need a halted core return
/// [`Error::NotHalted`] instead of halting it implicitly.
///
/// The session stays open until [`close`](Session::close) is called, even when every
/// handle is dropped, because the [`Engine`](crate::Engine) keeps one; find it again with
/// [`Engine::session`](crate::Engine::session).
#[derive(Clone)]
pub struct Session {
    inner: Arc<SessionInner>,
}

pub(crate) struct SessionInner {
    pub id: SessionId,
    pub probe: ProbeDescriptor,
    pub probe_info: ProbeInfo,
    pub target: TargetInfo,
    pub shared: Arc<Shared>,
    pub jobs: Mutex<Option<mpsc::Sender<Job>>>,
    pub events: broadcast::Sender<Event>,
    pub engine: Weak<EngineInner>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.inner.id)
            .field("probe", &self.inner.probe.id)
            .field("chip", &self.inner.target.chip)
            .finish()
    }
}

impl Session {
    pub(crate) fn from_inner(inner: SessionInner) -> Self {
        Self {
            inner: Arc::new(inner),
        }
    }

    /// The session's id.
    pub fn id(&self) -> SessionId {
        self.inner.id
    }

    /// The probe the session runs on.
    pub fn probe(&self) -> &ProbeDescriptor {
        &self.inner.probe
    }

    /// What the probe reported when it was opened.
    pub fn probe_info(&self) -> &ProbeInfo {
        &self.inner.probe_info
    }

    /// The attached chip: cores, memory map and guarded ranges.
    pub fn target(&self) -> &TargetInfo {
        &self.inner.target
    }

    /// The last known state of every core, without talking to the probe.
    ///
    /// The worker refreshes it after every call and on every poll (every
    /// [`EngineConfig::poll_interval`](crate::EngineConfig::poll_interval) while a core
    /// runs), so it is at most one poll interval old.
    pub fn state(&self) -> SessionState {
        self.inner
            .shared
            .state
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Reads every core's state from the target now.
    pub async fn refresh(&self) -> Result<SessionState> {
        self.call(|ctx| {
            ctx.poll()?;
            Ok(ctx.snapshot())
        })
        .await
    }

    /// Engine-wide events. Events of this session carry its id in
    /// [`Event::session`].
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// Waits for an event of this session that `matches` accepts.
    ///
    /// Subscribe-then-check races are the caller's to avoid: to wait for a state, check
    /// [`state`](Self::state) after calling this, or use [`wait_for_halt`](Self::wait_for_halt).
    /// Needs a Tokio runtime with the time driver enabled.
    pub async fn wait_for(
        &self,
        timeout: Duration,
        mut matches: impl FnMut(&Event) -> bool,
    ) -> Result<Event> {
        let rx = self.subscribe();
        self.wait_on(rx, timeout, "an event", |e| matches(e)).await
    }

    async fn wait_on(
        &self,
        mut rx: broadcast::Receiver<Event>,
        timeout: Duration,
        what: &str,
        mut matches: impl FnMut(&Event) -> bool,
    ) -> Result<Event> {
        let id = self.id();
        let wait = async {
            loop {
                match rx.recv().await {
                    Ok(event) if event.session == Some(id) => {
                        if matches(&event) {
                            return Ok(event);
                        }
                        match &event.kind {
                            EventKind::ProbeLost { message } => {
                                return Err(Error::ProbeLost(message.clone()));
                            }
                            EventKind::SessionClosed => return Err(Error::SessionClosed),
                            _ => {}
                        }
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return Err(Error::SessionClosed),
                }
            }
        };
        tokio::time::timeout(timeout, wait)
            .await
            .map_err(|_| Error::Timeout(format!("{what} after {} ms", timeout.as_millis())))?
    }

    /// Waits until `core` halts (or locks up) and returns its state. Returns at once if it
    /// is already halted. Needs a Tokio runtime with the time driver enabled.
    pub async fn wait_for_halt(&self, core: CoreId, timeout: Duration) -> Result<CoreState> {
        let rx = self.subscribe();
        let stopped = |s: &CoreState| matches!(s.run, RunState::Halted | RunState::LockedUp);
        if let Some(state) = self.state().cores.into_iter().find(|c| c.id == core) {
            if stopped(&state) {
                return Ok(state);
            }
        } else {
            return Err(Error::CoreNotFound(core));
        }
        self.wait_on(
            rx,
            timeout,
            "the core to halt",
            |e| matches!(&e.kind, EventKind::Halted { core: c, .. } if *c == core),
        )
        .await?;
        self.state()
            .cores
            .into_iter()
            .find(|c| c.id == core)
            .ok_or(Error::CoreNotFound(core))
    }

    // Run control.

    /// Halts a core and waits until it is halted.
    pub async fn halt(&self, core: CoreId) -> Result<CoreState> {
        self.call(move |ctx| ctx.halt(core)).await
    }

    /// Lets a halted core run. A hardware breakpoint at the current PC is stepped over
    /// first, so the core does not stop at it again straight away.
    pub async fn resume(&self, core: CoreId) -> Result<CoreState> {
        self.call(move |ctx| ctx.resume(core)).await
    }

    /// Executes one instruction on a halted core, with interrupts masked.
    pub async fn step(&self, core: CoreId) -> Result<CoreState> {
        self.call(move |ctx| ctx.step(core)).await
    }

    /// Resets the target. See [`ResetKind`]. A chip that a reset would lock out of debug
    /// (the STM32N6) is not reset: core 0 is started again from a program's vector table
    /// in RAM instead, as [`reset_from`](Self::reset_from) does with no table given.
    pub async fn reset(&self, kind: ResetKind) -> Result<SessionState> {
        self.reset_from(kind, None).await.map(|r| r.state)
    }

    /// Resets the target, and says whether it was really reset. On a chip that a reset
    /// would lock out of debug (the STM32N6), core 0 is started again from the vector
    /// table at `vector_table` instead, or when that holds none (or is `None`), from the
    /// table `VTOR` points at or the program last loaded into RAM; see
    /// [`ResetReport::restarted_from`]. Other chips ignore `vector_table`.
    pub async fn reset_from(
        &self,
        kind: ResetKind,
        vector_table: Option<u64>,
    ) -> Result<ResetReport> {
        self.call(move |ctx| ctx.reset(kind, vector_table)).await
    }

    // Registers.

    /// Reads registers of a halted core.
    pub async fn read_registers(
        &self,
        core: CoreId,
        registers: Vec<Register>,
    ) -> Result<Vec<RegisterValue>> {
        self.call(move |ctx| ctx.read_registers(core, &registers))
            .await
    }

    /// Reads every register of a halted core: the list in [`CoreInfo::registers`].
    pub async fn read_all_registers(&self, core: CoreId) -> Result<Vec<RegisterValue>> {
        let registers = self
            .target()
            .cores
            .get(usize::from(core.0))
            .ok_or(Error::CoreNotFound(core))?
            .registers
            .clone();
        self.read_registers(core, registers).await
    }

    /// Writes a register of a halted core.
    pub async fn write_register(&self, core: CoreId, register: Register, value: u64) -> Result<()> {
        self.call(move |ctx| ctx.write_register(core, register, value))
            .await
    }

    // Breakpoints and watchpoints.

    /// Sets a hardware breakpoint. Setting one that exists returns it unchanged.
    pub async fn set_breakpoint(&self, core: CoreId, address: u64) -> Result<Breakpoint> {
        self.call(move |ctx| ctx.set_breakpoint(core, address))
            .await
    }

    /// Clears a hardware breakpoint; returns whether one was set there.
    pub async fn clear_breakpoint(&self, core: CoreId, address: u64) -> Result<bool> {
        self.call(move |ctx| ctx.clear_breakpoint(core, address))
            .await
    }

    /// The hardware breakpoints set on a core. The total is in [`CoreInfo::breakpoints`].
    pub async fn breakpoints(&self, core: CoreId) -> Result<Vec<Breakpoint>> {
        self.call(move |ctx| ctx.breakpoints(core)).await
    }

    /// Sets a data watchpoint on `len` bytes at `address`. On ARMv6-M and ARMv7-M `len` is a
    /// power of two and `address` is aligned to it; on ARMv8-M `len` is 1, 2 or 4.
    pub async fn set_watchpoint(
        &self,
        core: CoreId,
        address: u64,
        len: u32,
        kind: WatchKind,
    ) -> Result<Watchpoint> {
        self.call(move |ctx| ctx.set_watchpoint(core, address, len, kind))
            .await
    }

    /// Clears the watchpoint at `address`; returns whether one was set there.
    pub async fn clear_watchpoint(&self, core: CoreId, address: u64) -> Result<bool> {
        self.call(move |ctx| ctx.clear_watchpoint(core, address))
            .await
    }

    /// The data watchpoints set on a core. The total is in [`CoreInfo::watchpoints`].
    pub async fn watchpoints(&self, core: CoreId) -> Result<Vec<Watchpoint>> {
        self.call(move |ctx| ctx.watchpoints(core)).await
    }

    // Memory.

    /// Reads `len` bytes at any address. Works while cores run.
    pub async fn read_memory(&self, address: u64, len: usize) -> Result<Vec<u8>> {
        self.call(move |ctx| ctx.read_memory(address, len)).await
    }

    /// Reads several ranges in one call, in order. Works while cores run; meant for
    /// pollers (such as RTT) that read a few small ranges each tick.
    pub async fn read_memory_ranges(&self, ranges: Vec<(u64, usize)>) -> Result<Vec<Vec<u8>>> {
        self.call(move |ctx| ctx.read_ranges(&ranges)).await
    }

    /// Reads `count` 32-bit words at a 4-byte aligned address with word accesses, for
    /// peripheral registers that need them.
    pub async fn read_words(&self, address: u64, count: usize) -> Result<Vec<u32>> {
        self.call(move |ctx| ctx.read_words(address, count)).await
    }

    /// Writes bytes at any address. Refuses writes that touch a
    /// [`GuardedRange`](crate::GuardedRange) with [`Error::Guarded`].
    pub async fn write_memory(&self, address: u64, data: Vec<u8>) -> Result<()> {
        self.call(move |ctx| ctx.write_memory(address, &data, None))
            .await
    }

    /// Writes 32-bit words at a 4-byte aligned address with word accesses. Refuses writes
    /// that touch a guarded range.
    pub async fn write_words(&self, address: u64, words: Vec<u32>) -> Result<()> {
        self.call(move |ctx| ctx.write_words(address, &words)).await
    }

    /// Writes bytes that touch the guarded range `confirmed`, which must be one of
    /// [`TargetInfo::guarded`] exactly. Call this only after a person has read
    /// `confirmed.consequence` and agreed: these writes cannot be undone.
    pub async fn write_memory_guarded(
        &self,
        address: u64,
        data: Vec<u8>,
        confirmed: GuardedRange,
    ) -> Result<()> {
        self.call(move |ctx| ctx.write_memory(address, &data, Some(&confirmed)))
            .await
    }

    // Faults.

    /// Decodes the fault state of a halted or locked-up core: fault kind, cause bits,
    /// fault addresses and the stacked frame. A locked-up core is halted to read it.
    pub async fn diagnose_fault(&self, core: CoreId) -> Result<FaultReport> {
        self.call(move |ctx| ctx.diagnose_fault(core)).await
    }

    // Flash.

    /// Programs an image into flash, sending progress to `progress` if given.
    ///
    /// The chip is reset first, with core 0 halted on its first instruction so that no
    /// firmware runs, and every other core is halted. A chip that a reset would lock out
    /// (the STM32N6) is halted instead, and is not reset afterwards either:
    /// [`FlashReport::reset_skipped`] says so. Only the sectors the image touches are
    /// erased (unless [`FlashOptions::erase_all`]), and bytes of those sectors outside the
    /// image are kept. The chip's flash driver uses the first 8 KiB of RAM at `0x2000_0000`, so RAM
    /// contents there are lost.
    ///
    /// Fails with [`Error::Guarded`] if the image touches a guarded range not listed in
    /// [`FlashOptions::allow_guarded`], with [`Error::Unsupported`] for chips without a
    /// flash driver (supported: STM32F4, nRF52, RP2040), and with [`Error::Flash`] when the
    /// controller reports an error or the read-back differs.
    pub async fn flash(
        &self,
        image: FlashImage,
        options: FlashOptions,
        progress: Option<tokio::sync::mpsc::UnboundedSender<FlashProgress>>,
    ) -> Result<FlashReport> {
        self.call(move |ctx| ctx.flash(&image, &options, progress.as_ref()))
            .await
    }

    // Lifetime.

    /// Chooses what closing the session does with cores that are halted at that moment.
    /// `true` leaves them halted, with halting debug on and the debug port powered, for
    /// another tool to pick up. `false` lets them run with halting debug off, as with no
    /// debugger attached. The choice starts as
    /// [`SessionOptions::leave_halted`](crate::SessionOptions::leave_halted).
    pub async fn leave_halted_on_close(&self, leave: bool) -> Result<()> {
        self.call(move |ctx| {
            ctx.set_leave_halted(leave);
            Ok(())
        })
        .await
    }

    /// Closes the session: hands the target back to its firmware and releases the probe,
    /// and removes the session from the engine. Breakpoints, watchpoints and fault vector
    /// catch are removed, and halted cores are let run unless
    /// [`leave_halted_on_close`](Self::leave_halted_on_close) says otherwise. Other handles
    /// of the session fail with [`Error::SessionClosed`] afterwards.
    pub fn close(&self) {
        self.inner
            .jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(engine) = self.inner.engine.upgrade() {
            engine.close(self.inner.id);
        }
    }

    /// Closes the session and waits until its worker has let go of the probe, so that
    /// another program can open the probe. A job already running (such as flashing)
    /// finishes first.
    pub async fn close_and_wait(&self, timeout: Duration) -> Result<()> {
        self.close();
        let Some(engine) = self.inner.engine.upgrade() else {
            return Ok(());
        };
        let deadline = tokio::time::Instant::now() + timeout;
        while engine.holds(self.inner.id, &self.inner.probe.id) {
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::Timeout(format!(
                    "session {} to let go of the probe after {} ms",
                    self.inner.id,
                    timeout.as_millis()
                )));
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        Ok(())
    }

    /// [`close_and_wait`](Self::close_and_wait) for code without an async runtime: blocks
    /// the calling thread until the worker has let go of the probe.
    ///
    /// A program that exits right after [`close`](Self::close) can end the worker in the
    /// middle of a probe command. Some probes, such as an ST-LINK, then stop answering
    /// until they are unplugged, so a program should close with this or
    /// `close_and_wait` before it exits.
    pub fn close_blocking(&self, timeout: Duration) -> Result<()> {
        self.close();
        let Some(engine) = self.inner.engine.upgrade() else {
            return Ok(());
        };
        let deadline = std::time::Instant::now() + timeout;
        while engine.holds(self.inner.id, &self.inner.probe.id) {
            if std::time::Instant::now() >= deadline {
                return Err(Error::Timeout(format!(
                    "session {} to let go of the probe after {} ms",
                    self.inner.id,
                    timeout.as_millis()
                )));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    /// Whether the session is still open and its probe answering.
    pub fn is_open(&self) -> bool {
        self.inner
            .jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
            && self.state().attached
    }

    /// Memory access for synchronous code, such as a poller on its own thread. Each call
    /// blocks the calling thread until the worker answers.
    ///
    /// Do not use it from inside an async task: it blocks the runtime thread, and Tokio
    /// panics when a blocking receive runs on one.
    pub fn blocking_memory(&self) -> crate::blocking::BlockingMemory {
        crate::blocking::BlockingMemory::new(self.clone())
    }

    fn send(&self, job: Job) -> Result<()> {
        let jobs = self.inner.jobs.lock().unwrap_or_else(|p| p.into_inner());
        jobs.as_ref()
            .ok_or(Error::SessionClosed)?
            .send(job)
            .map_err(|_| Error::SessionClosed)
    }

    fn job<R: Send + 'static>(
        f: impl FnOnce(&mut Context) -> Result<R> + Send + 'static,
    ) -> (Job, oneshot::Receiver<Result<R>>) {
        let (tx, rx) = oneshot::channel();
        let job: Job = Box::new(move |ctx: &mut Context| {
            let _ = tx.send(ctx.check_alive().and_then(|()| f(ctx)));
        });
        (job, rx)
    }

    /// Runs `f` on the worker and awaits its result.
    pub(crate) async fn call<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Context) -> Result<R> + Send + 'static,
    ) -> Result<R> {
        let (job, rx) = Self::job(f);
        self.send(job)?;
        rx.await.map_err(|_| Error::SessionClosed)?
    }

    /// Runs `f` on the worker and blocks the calling thread until it answers.
    pub(crate) fn call_blocking<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Context) -> Result<R> + Send + 'static,
    ) -> Result<R> {
        let (job, rx) = Self::job(f);
        self.send(job)?;
        rx.blocking_recv().map_err(|_| Error::SessionClosed)?
    }
}
