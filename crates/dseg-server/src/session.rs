//! One open session: the engine session plus what the server keeps beside it, such as the
//! firmware image, breakpoints, the lease and RTT capture.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use dseg_api::client::{ClientInfo, ClientKind};
use dseg_api::error::{ApiError, ApiResult, ErrorKind};
use dseg_api::handle::{BreakpointHandle, ProbeHandle, SessionHandle};
use dseg_api::methods::breakpoint::BreakpointInfo;
use dseg_api::methods::lease::LeaseInfo;
use dseg_api::methods::session::{ChipSummary, RttChannel, RttStatus};
use dseg_api::reply::Next;
use dseg_api::state::{CoreState, HaltReason, ImageStatus, Location, RunState, State};
use dseg_engine as engine;
use dseg_rtt::RttLog;
use dseg_rtt::service::RttService;
use serde_json::json;

use crate::convert::{halt_reason, run_state};
use crate::image::Image;

/// A breakpoint the server set.
#[derive(Clone, Debug)]
pub(crate) struct Bp {
    pub handle: BreakpointHandle,
    pub address: u64,
    pub location: Location,
    /// What the client asked for, such as "main.c:48".
    pub requested: String,
    /// Stop only when this holds, such as "speed > 100".
    pub condition: Option<String>,
    /// Stop only from this hit on.
    pub hit_count: Option<u32>,
    pub hits: u32,
    /// Set by the server for a step or a run, not by a client; not listed.
    pub temporary: bool,
}

impl Bp {
    pub fn info(&self) -> BreakpointInfo {
        BreakpointInfo {
            breakpoint: self.handle,
            location: self.location.clone(),
            requested: self.requested.clone(),
            condition: self.condition.clone(),
            hit_count: self.hit_count,
            hits: self.hits,
        }
    }
}

struct Lease {
    holder: Arc<ClientInfo>,
    /// When the holder's last control call started or ended.
    last_used: Instant,
    /// Control calls by the holder still running. A holder blocked in a long call, such as
    /// a ten-minute core.run_until, is busy rather than idle.
    active: u32,
}

/// After this long, a lease whose calls never reported back (a handler that panicked)
/// counts as idle again. Longer than any call may run.
const CALL_LIMIT: Duration = Duration::from_secs(15 * 60);

impl Lease {
    /// How long the holder has been idle, or `None` while one of its calls is running.
    fn idle_for(&self) -> Option<Duration> {
        let since = self.last_used.elapsed();
        (self.active == 0 || since >= CALL_LIMIT).then_some(since)
    }

    /// "active 3 s ago", or "busy with a call for 40 s".
    fn activity(&self) -> String {
        let since = self.last_used.elapsed().as_secs();
        match self.idle_for() {
            Some(_) => format!("active {since} s ago"),
            None => format!("busy with a call for {since} s"),
        }
    }
}

/// One open session.
pub(crate) struct Ses {
    pub handle: SessionHandle,
    pub probe: ProbeHandle,
    pub engine: engine::Session,
    image: RwLock<Option<Arc<Image>>>,
    image_status: Mutex<ImageStatus>,
    rtt: Mutex<Option<RttService>>,
    /// Every RTT record of the session, across restarts of the capture.
    pub rtt_log: RttLog,
    pub breakpoints: Mutex<Vec<Bp>>,
    /// Held while a breakpoint is set or cleared, so that `breakpoints` and the core's
    /// comparators change together.
    pub breakpoint_changes: tokio::sync::Mutex<()>,
    lease: Mutex<Option<Lease>>,
    clients: Mutex<BTreeMap<u64, String>>,
    /// Held across multi-step run control (source steps, run_until) so that two of them
    /// never interleave on one core.
    pub control: tokio::sync::Mutex<()>,
    /// Why the server itself halted a core, by core: run_until stopping on an RTT line, a
    /// variable or its timeout. The engine reports those halts as plain requests.
    halt_notes: Mutex<BTreeMap<u8, HaltNote>>,
}

/// Why the server halted a core; see [`Ses::expect_halt`].
struct HaltNote {
    reason: HaltReason,
    at: Instant,
    /// Whether the event pump has seen the halt it explains.
    seen: bool,
}

/// How long a halt note waits for its halt event before it no longer applies.
const HALT_NOTE_WAIT: Duration = Duration::from_secs(2);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Ses {
    pub fn new(engine: engine::Session) -> Ses {
        Ses {
            handle: SessionHandle(engine.id().0),
            probe: ProbeHandle::new(engine.probe().id.0.clone()),
            engine,
            image: RwLock::new(None),
            image_status: Mutex::new(ImageStatus::None),
            rtt: Mutex::new(None),
            rtt_log: RttLog::new(),
            breakpoints: Mutex::new(Vec::new()),
            breakpoint_changes: tokio::sync::Mutex::new(()),
            lease: Mutex::new(None),
            clients: Mutex::new(BTreeMap::new()),
            control: tokio::sync::Mutex::new(()),
            halt_notes: Mutex::new(BTreeMap::new()),
        }
    }

    // Why the server halted a core.

    /// Records why the server is about to halt `core`, so that the state block and the
    /// halt event give that reason instead of a plain halt request. Call it just before
    /// halting.
    pub fn expect_halt(&self, core: engine::CoreId, reason: HaltReason) {
        lock(&self.halt_notes).insert(
            core.0,
            HaltNote {
                reason,
                at: Instant::now(),
                seen: false,
            },
        );
    }

    /// The event pump saw `core` halt for `reason`: a request takes the waiting note's
    /// reason, which is returned; any other halt drops the note.
    pub fn halted_for(
        &self,
        core: engine::CoreId,
        reason: &engine::HaltReason,
    ) -> Option<HaltReason> {
        let mut notes = lock(&self.halt_notes);
        match notes.get_mut(&core.0) {
            Some(note)
                if matches!(reason, engine::HaltReason::Request)
                    && !note.seen
                    && note.at.elapsed() < HALT_NOTE_WAIT =>
            {
                note.seen = true;
                Some(note.reason.clone())
            }
            Some(_) => {
                notes.remove(&core.0);
                None
            }
            None => None,
        }
    }

    /// The server is about to resume `core`: the halt its note explains has already
    /// happened (a note is made just before halting), so the note no longer applies. This
    /// drops it now rather than when the event pump catches up with the halt and the
    /// resume, so that a halt soon after the resume is not given the old note's reason.
    pub fn resuming(&self, core: engine::CoreId) {
        lock(&self.halt_notes).remove(&core.0);
    }

    /// The event pump saw `core` resume or reset: a note whose halt has passed no longer
    /// applies. A note still waiting for its halt stays, since that halt follows.
    pub fn resumed(&self, core: Option<engine::CoreId>) {
        lock(&self.halt_notes)
            .retain(|c, note| !(note.seen && core.is_none_or(|core| core.0 == *c)));
    }

    /// The reason the server halted `core`, if it did and the core has not run since.
    fn halt_note(&self, core: engine::CoreId) -> Option<HaltReason> {
        lock(&self.halt_notes)
            .get(&core.0)
            .filter(|n| n.seen || n.at.elapsed() < HALT_NOTE_WAIT)
            .map(|n| n.reason.clone())
    }

    // The firmware image.

    pub fn image(&self) -> Option<Arc<Image>> {
        self.image.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// The image, or an error that says how to load one.
    pub fn require_image(&self, purpose: &str) -> ApiResult<Arc<Image>> {
        self.image().ok_or_else(|| {
            ApiError::new(
                ErrorKind::NoImage,
                format!("{} has no firmware image loaded, which {purpose} needs", self.handle),
            )
            .hint("Load the firmware's ELF file (built with debug information) with session.load_image.")
            .next(Next::new(
                "session.load_image",
                json!({"session": self.handle, "path": "<path to firmware.elf>"}),
                "Load the ELF the target runs.",
            ))
        })
    }

    pub fn set_image(&self, image: Arc<Image>, status: ImageStatus) {
        *self.image.write().unwrap_or_else(|p| p.into_inner()) = Some(image);
        *lock(&self.image_status) = status;
    }

    pub fn image_status(&self) -> ImageStatus {
        *lock(&self.image_status)
    }

    /// An address with its function and source line, when an image is loaded.
    pub fn location(&self, address: u64) -> Location {
        match self.image() {
            Some(image) => image.location(address),
            None => Location::address(address),
        }
    }

    /// What a value points into, such as "g_motor+4" or "motor_step+0x12".
    pub fn points_to(&self, value: u64) -> Option<String> {
        let image = self.image()?;
        if value < 0x100 {
            return None;
        }
        image.symbols.symbolize(value)
    }

    // The target.

    pub fn chip(&self) -> ChipSummary {
        let target = self.engine.target();
        ChipSummary {
            name: target.chip.clone(),
            core: target
                .cores
                .first()
                .map(|c| c.core_type.clone())
                .unwrap_or_default(),
            cores: target.cores.len() as u8,
        }
    }

    /// A core of the target, by index; core 0 when left out.
    pub fn core(&self, core: Option<u8>) -> ApiResult<engine::CoreId> {
        let index = core.unwrap_or(0);
        let count = self.engine.target().cores.len();
        if usize::from(index) >= count.max(1) {
            return Err(ApiError::invalid_params(format!(
                "{} has {count} core{}; core {index} does not exist",
                self.chip().name,
                if count == 1 { "" } else { "s" }
            ))
            .hint("Cores are numbered from 0; leave `core` out for core 0."));
        }
        Ok(engine::CoreId(index))
    }

    /// Whether `core` is a RISC-V hart rather than a Cortex-M core.
    pub fn is_riscv(&self, core: engine::CoreId) -> bool {
        self.engine
            .target()
            .cores
            .get(usize::from(core.0))
            .is_some_and(|c| c.arch.starts_with("rv"))
    }

    /// The run state of a core, from the engine's latest poll.
    pub fn core_state(&self, core: engine::CoreId) -> Option<engine::CoreState> {
        self.engine.state().cores.into_iter().find(|c| c.id == core)
    }

    pub fn is_halted(&self, core: engine::CoreId) -> bool {
        self.core_state(core)
            .is_some_and(|c| matches!(c.run, engine::RunState::Halted | engine::RunState::LockedUp))
    }

    /// Whether the session holds a core in reset.
    pub fn is_in_reset(&self, core: engine::CoreId) -> bool {
        self.core_state(core)
            .is_some_and(|c| c.run == engine::RunState::InReset)
    }

    /// An error saying a core must be halted first, with the call that does it.
    pub fn must_halt(&self, core: engine::CoreId, purpose: &str) -> ApiError {
        if self.is_in_reset(core) {
            return ApiError::new(
                ErrorKind::NotHalted,
                format!(
                    "core {} is held in reset; {purpose} needs it halted",
                    core.0
                ),
            )
            .next(Next::new(
                "core.reset",
                json!({"session": self.handle, "mode": "halt"}),
                "Let go of the reset and halt at the first instruction, then repeat the call.",
            ));
        }
        if self
            .core_state(core)
            .is_some_and(|c| c.run == engine::RunState::Unreachable)
        {
            return ApiError::new(
                ErrorKind::TargetNotResponding,
                format!("the target stopped answering; {purpose} needs it halted"),
            )
            .hint("Check the target's power and cable. The session goes on by itself once the target answers again.");
        }
        ApiError::new(
            ErrorKind::NotHalted,
            format!("core {} is running; {purpose} needs it halted", core.0),
        )
        .hint("Halt it with core.halt, or stop it where you want with core.run_until or a breakpoint.")
        .next(Next::new(
            "core.halt",
            json!({"session": self.handle, "core": core.0}),
            "Halt the core, then repeat the call.",
        ))
    }

    /// The state block every answer about this session carries.
    pub fn state(&self) -> State {
        let s = self.engine.state();
        let attached = s.attached && self.engine.is_open();
        let mut cores = s.cores.iter();
        let first = cores.next();
        let run = first.map_or(
            if attached {
                RunState::Unknown
            } else {
                RunState::Detached
            },
            |c| run_state(c.run, attached),
        );
        let mut state = State::new(self.handle, run);
        if let Some(c) = first {
            state.pc = c.pc.map(|pc| self.location(pc));
            if matches!(run, RunState::Halted | RunState::LockedUp) {
                state.halt_reason = c
                    .halt_reason
                    .as_ref()
                    .map(|r| halt_reason(r, |a| self.breakpoint_at(a)));
                if state.halt_reason == Some(HaltReason::Request)
                    && let Some(note) = self.halt_note(c.id)
                {
                    state.halt_reason = Some(note);
                }
            }
        }
        state.vtref_v = s.target_voltage_mv.map(|mv| f32::from(mv) / 1000.0);
        state.image = Some(self.image_status());
        state.controlled_by = lock(&self.lease).as_ref().map(|l| l.holder.label());
        state.other_cores = cores
            .map(|c| CoreState {
                core: c.id.0,
                run: run_state(c.run, attached),
                pc: c.pc.map(|pc| self.location(pc)),
            })
            .collect();
        state
    }

    // Breakpoints.

    /// The client breakpoint at an address, if any.
    pub fn breakpoint_at(&self, address: u64) -> Option<BreakpointHandle> {
        lock(&self.breakpoints)
            .iter()
            .find(|b| b.address == address && !b.temporary)
            .map(|b| b.handle)
    }

    /// Client breakpoints, oldest first.
    pub fn breakpoint_infos(&self) -> Vec<BreakpointInfo> {
        lock(&self.breakpoints)
            .iter()
            .filter(|b| !b.temporary)
            .map(Bp::info)
            .collect()
    }

    // Clients and the lease.

    /// Notes that a client used the session.
    pub fn touch_client(&self, client: &ClientInfo) {
        lock(&self.clients).insert(client.id, client.label());
    }

    pub fn clients(&self) -> Vec<String> {
        lock(&self.clients).values().cloned().collect()
    }

    pub fn forget_client(&self, client: u64) {
        lock(&self.clients).remove(&client);
    }

    /// Gives the lease to `client` if it may have it, renewing it if it already does.
    /// Returns a sentence when control changed hands.
    ///
    /// `call` says the claim is for a control call that is about to run: the lease then
    /// counts the call as running until [`Ses::end_call`], so the holder is not idle
    /// while it waits in a long one.
    pub fn claim(
        &self,
        client: &Arc<ClientInfo>,
        idle: Duration,
        call: bool,
    ) -> ApiResult<Option<String>> {
        let mut lease = lock(&self.lease);
        let take = |lease: &mut Option<Lease>| {
            *lease = Some(Lease {
                holder: client.clone(),
                last_used: Instant::now(),
                active: u32::from(call),
            });
        };
        match lease.as_mut() {
            None => {
                take(&mut lease);
                Ok(Some(format!("{} took control of {}", client.label(), self.handle)))
            }
            Some(l) if l.holder.id == client.id => {
                l.last_used = Instant::now();
                l.active += u32::from(call);
                Ok(None)
            }
            Some(l) if l.idle_for().is_some_and(|d| d >= idle) => {
                let before = format!(
                    "{} took control of {} from {}, idle for {} s",
                    client.label(),
                    self.handle,
                    l.holder.label(),
                    l.last_used.elapsed().as_secs()
                );
                take(&mut lease);
                Ok(Some(before))
            }
            Some(l) if client.kind == ClientKind::Person && l.holder.kind != ClientKind::Person => {
                let before = format!(
                    "{} took control of {} from {}",
                    client.label(),
                    self.handle,
                    l.holder.label()
                );
                take(&mut lease);
                Ok(Some(before))
            }
            Some(l) => Err(ApiError::new(
                ErrorKind::LeaseHeld,
                format!(
                    "{} is controlled by {}, {}",
                    self.handle,
                    l.holder.label(),
                    l.activity()
                ),
            )
            .hint(format!(
                "Reading still works. Control passes to the next caller once the holder has been idle for {} s after its last call; a person can take it at any time.",
                idle.as_secs()
            ))
            .next(Next::new(
                "lease.status",
                json!({"session": self.handle}),
                "See who holds it and how long it has been idle.",
            ))),
        }
    }

    /// Notes that a control call `client` made (and [`Ses::claim`]ed for) has finished.
    /// The holder's idle time counts from now.
    pub fn end_call(&self, client: u64) {
        if let Some(l) = lock(&self.lease).as_mut()
            && l.holder.id == client
        {
            l.active = l.active.saturating_sub(1);
            l.last_used = Instant::now();
        }
    }

    /// Releases the lease if `client` holds it. Returns whether it did.
    pub fn release(&self, client: u64) -> bool {
        let mut lease = lock(&self.lease);
        if lease.as_ref().is_some_and(|l| l.holder.id == client) {
            *lease = None;
            return true;
        }
        false
    }

    /// The id of the client holding the lease, if any.
    pub fn lease_holder(&self) -> Option<u64> {
        lock(&self.lease).as_ref().map(|l| l.holder.id)
    }

    pub fn lease_info(&self, client: &ClientInfo) -> LeaseInfo {
        let lease = lock(&self.lease);
        LeaseInfo {
            session: self.handle,
            holder: lease.as_ref().map(|l| l.holder.label()),
            holder_kind: lease.as_ref().map(|l| l.holder.kind),
            yours: lease.as_ref().is_some_and(|l| l.holder.id == client.id),
            idle_s: lease
                .as_ref()
                .and_then(Lease::idle_for)
                .map(|d| (d.as_secs_f64() * 10.0).round() / 10.0),
        }
    }

    // RTT.

    /// Starts (or restarts) RTT capture, using the image to find the control block and
    /// decode defmt when one is loaded. Records go on in the same log.
    pub fn start_rtt(&self) {
        self.stop_rtt();
        let image = self.image();
        let firmware = image.as_ref().and_then(|i| i.firmware.clone());
        let target = self.engine.target();
        let mut locate = dseg_rtt::engine::locate(target, firmware.as_deref());
        // An ELF without the control block's symbol may be stale, or name it differently:
        // after its RAM sections, scan the rest of the target's RAM too.
        if firmware.is_some()
            && let dseg_rtt::locate::Locate::Scan(regions) = &mut locate
        {
            regions.extend(dseg_rtt::engine::ram_regions(target));
        }
        let mut config = dseg_rtt::SessionConfig::new(locate);
        config.firmware = firmware;
        config.source = Some(self.handle.to_string());
        let service = dseg_rtt::engine::start(&self.engine, config, self.rtt_log.clone());
        *lock(&self.rtt) = Some(service);
    }

    /// Stops RTT capture; the log stays readable.
    pub fn stop_rtt(&self) {
        let service = lock(&self.rtt).take();
        if let Some(service) = service {
            service.stop();
        }
    }

    /// Reads what the firmware has written to RTT but capture has not read yet, waiting
    /// up to a quarter of a second. Called when the core halts, so that the last lines
    /// before the halt, such as a fault handler's message, are in the log.
    pub async fn drain_rtt(self: &Arc<Self>) {
        let ses = self.clone();
        let _ = tokio::task::spawn_blocking(move || {
            ses.with_rtt(|s| s.drain(Duration::from_millis(250)))
        })
        .await;
    }

    /// Runs `f` on the RTT service, if capture is running.
    pub fn with_rtt<R>(&self, f: impl FnOnce(&RttService) -> R) -> Option<R> {
        lock(&self.rtt).as_ref().map(f)
    }

    pub fn rtt_status(&self) -> Option<RttStatus> {
        let status = self.with_rtt(RttService::status)?;
        let channel = |c: &dseg_rtt::session::ChannelStatus| RttChannel {
            index: u8::try_from(c.index).unwrap_or(u8::MAX),
            name: c.name.clone().filter(|n| !n.is_empty()),
            format: c.format.map(|f| f.to_string()),
            size: c.size,
            bytes: c.bytes,
            full: c.full,
        };
        let up = status
            .channels
            .iter()
            .filter(|c| c.direction == dseg_rtt::layout::Direction::Up)
            .map(channel)
            .collect();
        let down = status
            .channels
            .iter()
            .filter(|c| c.direction == dseg_rtt::layout::Direction::Down)
            .map(channel)
            .collect();
        let next = self.rtt_log.next_seq();
        Some(RttStatus {
            attached: status.attached,
            waiting_for: status.waiting_for,
            up_channels: up,
            down_channels: down,
            records: self.rtt_log.len() as u64,
            cursor: next.saturating_sub(1),
        })
    }
}

impl Drop for Ses {
    fn drop(&mut self) {
        self.stop_rtt();
    }
}
