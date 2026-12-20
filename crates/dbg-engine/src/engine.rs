//! The engine: the registry of probes and open sessions.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use dbg_core::cmsis_dap::CmsisDap;
use dbg_core::cmsis_dap::sim::DapSim;
use dbg_core::recording::{Recorder, Recording, Replay};
use dbg_core::sim::{SharedSim, SimChip, SimTarget};
use dbg_core::target::{self, AttachOptions, Target};
use tokio::sync::{broadcast, oneshot};

use crate::error::{Error, Result};
use crate::session::{Session, SessionInner};
use crate::types::*;
use crate::worker::{AttachSetup, BoxProbe, BoxTransport, Context, Shared};

/// Engine settings.
#[derive(Clone, Debug)]
pub struct EngineConfig {
    /// How often the worker polls a running core for halts. Halted cores are polled five
    /// times less often (and at least every 500 ms) to notice resets.
    pub poll_interval: Duration,
    /// List and open USB probes. Turn off for tests that use only simulators.
    pub usb: bool,
    /// Events buffered per subscriber before slow subscribers start missing them.
    pub event_capacity: usize,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_millis(20),
            usb: true,
            event_capacity: 1024,
        }
    }
}

/// Options for [`Engine::open`].
#[derive(Clone, Debug)]
pub struct SessionOptions {
    /// Chip name to use instead of detection, such as `nRF52840` or `STM32L476RG`.
    ///
    /// Names of the built-in families (STM32F4, STM32N6, nRF52, RP2040) use their
    /// hand-written support. Any other name is looked up in CMSIS-Packs: first those in
    /// [`packs`](Self::packs), then those installed in the CMSIS pack root
    /// ([`dbg_pack::pack_root`]). A device found in a pack listed in `packs` wins over a
    /// built-in family, so a pack can stand in for the built-in support.
    pub chip: Option<String>,
    /// CMSIS-Packs to look the chip up in before the installed ones: `.pack` files,
    /// unpacked packs, `.pdsc` files, or directories of packs.
    pub packs: Vec<PathBuf>,
    /// SWD clock in Hz; `None` uses the probe's default.
    pub clock_hz: Option<u32>,
    /// Hold reset while connecting, for firmware that disables the debug pins.
    pub connect_under_reset: bool,
    /// Halt every core after attaching. With [`connect_under_reset`](Self::connect_under_reset)
    /// the cores halt on their first instruction after reset; otherwise they halt wherever
    /// they are.
    pub halt: bool,
    /// Leave cores that are halted when the session closes halted, with halting debug
    /// enabled and the debug port powered, for another tool to pick up. By default closing
    /// lets every core run with halting debug off, as with no debugger attached.
    /// Breakpoints, watchpoints and vector catch are removed either way.
    pub leave_halted: bool,
    /// Halt a core when it takes any fault (vector catch), so that the fault shows up as
    /// [`HaltReason::Fault`] with the faulting state intact. Turn it off for firmware that
    /// relies on its own fault handlers running.
    pub catch_faults: bool,
    /// Record every CMSIS-DAP packet of the session to this file, in the format of
    /// `dbg_core::recording`, for bug reports and for replay tests. A recorded session
    /// does not poll the cores in the background, so that its traffic depends only on the
    /// calls made and replays exactly.
    pub record: Option<PathBuf>,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            chip: None,
            packs: Vec::new(),
            clock_hz: None,
            connect_under_reset: false,
            halt: false,
            leave_halted: false,
            catch_faults: true,
            record: None,
        }
    }
}

/// A simulated probe registered with [`Engine::add_simulator`].
///
/// [`sim`](Self::sim) gives the test direct access to the simulated target: poke and peek
/// its memory as firmware would, or make its core hit a breakpoint or take a fault.
#[derive(Clone, Debug)]
pub struct Simulator {
    /// The probe id to pass to [`Engine::open`].
    pub id: ProbeId,
    /// The simulated target.
    pub sim: SharedSim,
}

/// The engine: owns every probe and session of a process.
///
/// Cheap to clone; every clone is the same engine.
#[derive(Clone, Debug)]
pub struct Engine {
    inner: Arc<EngineInner>,
}

/// How long [`Engine::open`] waits for a just-closed session to let go of the probe; a
/// session closed during a long job (such as flashing) finishes the job first.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub(crate) struct EngineInner {
    config: EngineConfig,
    events: broadcast::Sender<Event>,
    registry: Mutex<Registry>,
}

#[derive(Debug, Default)]
struct Registry {
    simulators: BTreeMap<ProbeId, SharedSim>,
    replays: BTreeMap<ProbeId, Recording>,
    sessions: BTreeMap<SessionId, Session>,
    /// Probes in use: by an open or opening session, or by a closed session whose worker
    /// thread has not let go of the probe yet.
    open: BTreeMap<ProbeId, SessionId>,
    next_session: u32,
    next_simulator: u32,
    next_replay: u32,
}

impl EngineInner {
    fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Removes a session that failed to open, together with its claim on the probe.
    pub(crate) fn forget(&self, session: SessionId, probe: &ProbeId) {
        let mut registry = self.registry();
        registry.sessions.remove(&session);
        if registry.open.get(probe) == Some(&session) {
            registry.open.remove(probe);
        }
    }

    /// Removes a closed session. Its claim on the probe stays until its worker thread
    /// lets go of the probe and calls [`release`](Self::release).
    pub(crate) fn close(&self, session: SessionId) {
        self.registry().sessions.remove(&session);
    }

    /// Whether `session` still holds its claim on `probe`.
    pub(crate) fn holds(&self, session: SessionId, probe: &ProbeId) -> bool {
        self.registry().open.get(probe) == Some(&session)
    }

    /// Drops a session's claim on its probe; called by the worker thread as it ends.
    pub(crate) fn release(&self, session: SessionId, probe: &ProbeId) {
        let mut registry = self.registry();
        if registry.open.get(probe) == Some(&session) {
            registry.open.remove(probe);
        }
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new(EngineConfig::default())
    }
}

impl Engine {
    /// Creates an engine. Nothing touches USB until probes are listed or opened.
    pub fn new(config: EngineConfig) -> Self {
        let (events, _) = broadcast::channel(config.event_capacity.max(16));
        Self {
            inner: Arc::new(EngineInner {
                config,
                events,
                registry: Mutex::new(Registry::default()),
            }),
        }
    }

    /// The engine's settings.
    pub fn config(&self) -> &EngineConfig {
        &self.inner.config
    }

    /// Every event of every session, as it happens.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// Registers a simulated probe with `sim` behind it and returns its handle.
    ///
    /// Use [`SimTarget::free_running`] for a core that keeps running when resumed. Without
    /// a chip model, the simulated chip is described as having 512 KiB of flash at 0 (with
    /// no flash driver), 128 KiB of RAM at `0x2000_0000`, and 16 bytes of guarded "option
    /// bytes" at `0x1FFF_C000` for exercising the irreversible-write guard. With a chip
    /// model ([`SimTarget::with_chip`]), the chip is identified, and flashed, like the
    /// real one.
    pub fn add_simulator(&self, sim: SimTarget) -> Simulator {
        let mut registry = self.inner.registry();
        let id = ProbeId(format!("sim-{}", registry.next_simulator));
        registry.next_simulator += 1;
        let sim = SharedSim::new(sim);
        registry.simulators.insert(id.clone(), sim.clone());
        Simulator { id, sim }
    }

    /// Registers a recorded session as a probe. Opening it replays the recording: the
    /// session's calls must send exactly the recorded commands. Background polling is off
    /// for replayed sessions, so that the traffic does not depend on timing.
    pub fn add_replay(&self, recording: Recording) -> ProbeId {
        let mut registry = self.inner.registry();
        let id = ProbeId(format!("replay-{}", registry.next_replay));
        registry.next_replay += 1;
        registry.replays.insert(id.clone(), recording);
        id
    }

    /// Every probe the engine can open: simulators, replays, then USB probes.
    pub async fn probes(&self) -> Result<Vec<ProbeDescriptor>> {
        let mut list: Vec<ProbeDescriptor> = {
            let registry = self.inner.registry();
            let local = |id: &ProbeId, name: &str, kind| ProbeDescriptor {
                id: id.clone(),
                name: name.into(),
                kind,
                vendor_id: None,
                product_id: None,
                serial_number: None,
                location: None,
                session: registry.open.get(id).copied(),
            };
            let sims = registry
                .simulators
                .keys()
                .map(|id| local(id, "Simulated probe", ProbeKind::Simulated));
            let replays = registry
                .replays
                .keys()
                .map(|id| local(id, "Recorded session", ProbeKind::Replay));
            sims.chain(replays).collect()
        };
        #[cfg(feature = "usb")]
        if self.inner.config.usb {
            let usb = crate::usb::list_probes()?;
            let registry = self.inner.registry();
            list.extend(usb.into_iter().map(|mut p| {
                p.session = registry.open.get(&p.id).copied();
                p
            }));
        }
        Ok(list)
    }

    /// The open session with this id.
    pub fn session(&self, id: SessionId) -> Option<Session> {
        self.inner.registry().sessions.get(&id).cloned()
    }

    /// Every open session.
    pub fn sessions(&self) -> Vec<Session> {
        self.inner.registry().sessions.values().cloned().collect()
    }

    /// Opens a session on a probe: connects to the target, identifies it and prepares its
    /// cores (debug enabled, stale breakpoints cleared, fault catching as configured).
    ///
    /// Fails with [`Error::ProbeBusy`] if the probe already has a session; use that one.
    pub async fn open(&self, probe: &ProbeId, options: SessionOptions) -> Result<Session> {
        let descriptor = self
            .probes()
            .await?
            .into_iter()
            .find(|p| &p.id == probe)
            .ok_or_else(|| Error::ProbeNotFound(probe.clone()))?;
        // A session that was just closed may still be letting go of the probe.
        let deadline = tokio::time::Instant::now() + RELEASE_TIMEOUT;
        let id = loop {
            {
                let mut registry = self.inner.registry();
                match registry.open.get(probe) {
                    None => {
                        registry.next_session += 1;
                        let id = SessionId(registry.next_session);
                        registry.open.insert(probe.clone(), id);
                        break id;
                    }
                    Some(&session) if registry.sessions.contains_key(&session) => {
                        return Err(Error::ProbeBusy {
                            probe: probe.clone(),
                            session,
                        });
                    }
                    Some(_) => {}
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::Timeout(format!(
                    "the closed session on `{probe}` to let go of the probe"
                )));
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        };
        let result = self.start(id, descriptor, options).await;
        if result.is_err() {
            self.inner.forget(id, probe);
        }
        result
    }

    /// Opens the packet transport of a probe, wrapped in a recorder if asked.
    fn open_probe(
        &self,
        descriptor: &ProbeDescriptor,
        options: &SessionOptions,
    ) -> Result<BoxProbe> {
        let transport: BoxTransport = match descriptor.kind {
            ProbeKind::Simulated => {
                let sim = self
                    .inner
                    .registry()
                    .simulators
                    .get(&descriptor.id)
                    .cloned()
                    .ok_or_else(|| Error::ProbeNotFound(descriptor.id.clone()))?;
                // Simulators speak CMSIS-DAP with full-speed packets, like a basic probe.
                Box::new(DapSim::new(sim, 64, 4))
            }
            ProbeKind::Replay => {
                let recording = self
                    .inner
                    .registry()
                    .replays
                    .get(&descriptor.id)
                    .cloned()
                    .ok_or_else(|| Error::ProbeNotFound(descriptor.id.clone()))?;
                Box::new(Replay::new(recording))
            }
            #[cfg(feature = "usb")]
            ProbeKind::CmsisDap => crate::usb::open(descriptor)?,
            #[cfg(feature = "usb")]
            ProbeKind::StLink => {
                // Recordings hold CMSIS-DAP packets; an ST-LINK speaks its own protocol.
                if options.record.is_some() {
                    return Err(Error::Unsupported(
                        "sessions can only be recorded through CMSIS-DAP probes".into(),
                    ));
                }
                return crate::usb::open_stlink(descriptor);
            }
            #[cfg(feature = "usb")]
            ProbeKind::JLink => {
                // Recordings hold CMSIS-DAP packets; a J-Link speaks its own protocol.
                if options.record.is_some() {
                    return Err(Error::Unsupported(
                        "sessions can only be recorded through CMSIS-DAP probes".into(),
                    ));
                }
                return crate::usb::open_jlink(descriptor);
            }
            #[cfg(not(feature = "usb"))]
            ProbeKind::CmsisDap | ProbeKind::StLink | ProbeKind::JLink => {
                return Err(Error::Unsupported("this build has no USB support".into()));
            }
        };
        let transport: BoxTransport = match &options.record {
            Some(path) => {
                let file = std::fs::File::create(path).map_err(|e| {
                    Error::InvalidArgument(format!("cannot create {}: {e}", path.display()))
                })?;
                let comments = [format!("probe: {} ({})", descriptor.id, descriptor.name)];
                let comments: Vec<&str> = comments.iter().map(String::as_str).collect();
                Box::new(Recorder::new(transport, file, &comments)?)
            }
            None => transport,
        };
        Ok(Box::new(CmsisDap::new(transport)?))
    }

    async fn start(
        &self,
        id: SessionId,
        descriptor: ProbeDescriptor,
        options: SessionOptions,
    ) -> Result<Session> {
        let probe = self.open_probe(&descriptor, &options)?;
        // A simulator without a chip model gets a made-up chip description; one with a
        // model is identified like real hardware.
        let simulated = descriptor.kind == ProbeKind::Simulated
            && self
                .inner
                .registry()
                .simulators
                .get(&descriptor.id)
                .is_some_and(|sim| matches!(sim.lock().chip(), SimChip::Generic));
        let poll = match descriptor.kind {
            ProbeKind::Replay => None,
            _ if options.record.is_some() => None,
            _ => Some(self.inner.config.poll_interval),
        };
        let shared = Arc::new(Shared {
            state: RwLock::new(SessionState {
                session: id,
                probe: descriptor.id.clone(),
                attached: true,
                target_voltage_mv: None,
                cores: Vec::new(),
                updated_us: now_us(),
            }),
        });
        let (jobs_tx, jobs_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = oneshot::channel();
        let events = self.inner.events.clone();
        let thread_shared = shared.clone();
        let engine = Arc::downgrade(&self.inner);
        let probe_id = descriptor.id.clone();
        std::thread::Builder::new()
            .name(format!("dbg-session-{id}"))
            .spawn(move || {
                let attached = attach(probe, simulated, &options);
                let (target, probe_info, info) = match attached {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                let mut ctx = Context::new(target, info.clone(), id, thread_shared, events);
                let setup = AttachSetup {
                    halt: options.halt,
                    catch_faults: options.catch_faults,
                    out_of_reset: options.connect_under_reset,
                    leave_halted: options.leave_halted,
                };
                if let Err(e) = ctx.setup(&setup) {
                    // Setup may have enabled halting debug, set vector catch or halted a
                    // core before it failed; hand the board back to its firmware.
                    ctx.detach();
                    let _ = ready_tx.send(Err(e));
                    return;
                }
                if ready_tx.send(Ok((probe_info, info))).is_err() {
                    return;
                }
                ctx.run(jobs_rx, poll);
                // `run` consumed the context, so the probe is closed by now.
                if let Some(engine) = engine.upgrade() {
                    engine.release(id, &probe_id);
                }
            })
            .map_err(|e| Error::Unsupported(format!("cannot start a session thread: {e}")))?;
        let (probe_info, target) = ready_rx
            .await
            .map_err(|_| Error::ProbeLost("the session thread stopped while attaching".into()))??;
        let session = Session::from_inner(SessionInner {
            id,
            probe: ProbeDescriptor {
                session: Some(id),
                ..descriptor.clone()
            },
            probe_info,
            target,
            shared,
            jobs: Mutex::new(Some(jobs_tx)),
            events: self.inner.events.clone(),
            engine: Arc::downgrade(&self.inner),
        });
        self.inner.registry().sessions.insert(id, session.clone());
        let _ = self.inner.events.send(Event {
            at_us: now_us(),
            session: Some(id),
            kind: EventKind::SessionOpened {
                probe: descriptor.id,
            },
        });
        Ok(session)
    }
}

/// Opens the target behind `probe` and describes it. Runs on the session thread.
fn attach(
    mut probe: BoxProbe,
    simulated: bool,
    options: &SessionOptions,
) -> Result<(Target<BoxProbe>, ProbeInfo, TargetInfo)> {
    let raw = probe.info()?;
    let details = probe.details();
    let caps = raw.capabilities;
    use dbg_core::proto::Capabilities as C;
    let probe_info = ProbeInfo {
        firmware: details.firmware.clone(),
        protocol: details.protocol.clone().unwrap_or_else(|| "unknown".into()),
        capabilities: ProbeCapabilities {
            swd: caps.contains(C::SWD),
            jtag: caps.contains(C::JTAG),
            swo: caps.contains(C::SWO),
            target_voltage: caps.contains(C::VOLTAGE_SENSE),
            target_power: caps.contains(C::TARGET_POWER),
            probe_side_rtt: false,
        },
        clock_hz: options.clock_hz,
    };
    let attach_options = AttachOptions {
        clock_hz: options.clock_hz,
        chip: options.chip.clone(),
        definition: chip_definition(options.chip.as_deref(), &options.packs)?.map(Arc::new),
        connect_under_reset: options.connect_under_reset,
    };
    let target = Target::attach(probe, &attach_options)?;
    let mut description = target.description().clone();
    if simulated {
        description.name = "Simulated Cortex-M4F".into();
        description.family = Some("sim".into());
        description.vendor = None;
        description.memory = vec![
            target::MemoryRegion {
                erase_size: Some(4096),
                ..target::MemoryRegion::new("FLASH", target::MemoryKind::Flash, 0, 512 * 1024)
            },
            target::MemoryRegion::new("SRAM", target::MemoryKind::Ram, 0x2000_0000, 128 * 1024),
            target::MemoryRegion::new("OPTION", target::MemoryKind::Flash, 0x1FFF_C000, 16),
        ];
        description.guarded = vec![target::GuardedRange {
            start: 0x1FFF_C000,
            size: 16,
            what: "simulated option bytes".into(),
            consequence: "In a real chip this would lock the debug port for good.".into(),
        }];
    }
    let info = target_info(&description);
    Ok((target, probe_info, info))
}

/// The CMSIS-Pack description of the chip named `chip`, unless a built-in family covers
/// it; see [`SessionOptions::chip`].
/// The chip families the engine knows itself, as their names are written. Their chips need
/// no CMSIS-Pack; every other chip named in [`SessionOptions::chip`] is looked up in packs.
pub const BUILT_IN_FAMILIES: &[&str] = &["STM32F4", "STM32N6", "nRF52", "RP2040"];

/// The built-in family that the chip named `chip` belongs to, if any.
pub fn built_in_family(chip: &str) -> Option<&'static str> {
    let lower = chip.trim().to_ascii_lowercase();
    BUILT_IN_FAMILIES
        .iter()
        .copied()
        .find(|family| lower.starts_with(&family.to_ascii_lowercase()))
}

fn chip_definition(
    chip: Option<&str>,
    packs: &[PathBuf],
) -> Result<Option<dbg_core::chips::ChipDefinition>> {
    let Some(name) = chip.map(str::trim).filter(|n| !n.is_empty()) else {
        return Ok(None);
    };
    let lower = name.to_ascii_lowercase();
    if lower == "generic" || lower == "cortex-m" {
        return Ok(None);
    }
    if !packs.is_empty() {
        let mut library = dbg_pack::Library::new();
        for pack in packs {
            library.add(pack);
        }
        match library.find(name) {
            Ok(definition) => return Ok(Some(definition)),
            Err(dbg_pack::Error::NotFound(_)) => {}
            Err(e) => return Err(pack_error(e)),
        }
    }
    if built_in_family(name).is_some() {
        return Ok(None);
    }
    dbg_pack::Library::installed()
        .find(name)
        .map(Some)
        .map_err(|e| match e {
            dbg_pack::Error::NotFound(message) => Error::Unsupported(format!(
                "chip {name}: it is not one of the built-in families ({}) and {message}",
                BUILT_IN_FAMILIES.join(", ")
            )),
            other => pack_error(other),
        })
}

fn pack_error(e: dbg_pack::Error) -> Error {
    match e {
        dbg_pack::Error::Ambiguous { .. } => Error::InvalidArgument(e.to_string()),
        other => Error::Unsupported(format!("CMSIS-Pack: {other}")),
    }
}

fn target_info(d: &target::TargetDescription) -> TargetInfo {
    TargetInfo {
        chip: d.name.clone(),
        family: d.family.clone(),
        vendor: d.vendor.clone(),
        dpidr: d.dpidr.0,
        cores: d
            .cores
            .iter()
            .enumerate()
            .map(|(i, c)| CoreInfo {
                id: CoreId(i as u8),
                name: c.name.clone(),
                core_type: c.core_type.into(),
                arch: c.arch.as_str().into(),
                cpuid: c.cpuid.0,
                has_fpu: c.has_fpu,
                breakpoints: c.breakpoints,
                watchpoints: c.watchpoints,
                registers: dbg_core::cortex_m::CoreRegister::all(c.arch, c.has_fpu)
                    .into_iter()
                    .map(Register)
                    .collect(),
            })
            .collect(),
        memory: d
            .memory
            .iter()
            .map(|m| MemoryRegion {
                name: m.name.clone(),
                kind: match m.kind {
                    target::MemoryKind::Ram => MemoryKind::Ram,
                    target::MemoryKind::Flash => MemoryKind::Flash,
                    target::MemoryKind::Rom => MemoryKind::Rom,
                    target::MemoryKind::Peripheral => MemoryKind::Peripheral,
                },
                start: m.start,
                size: m.size,
                erase_size: m.erase_size,
            })
            .collect(),
        guarded: d
            .guarded
            .iter()
            .map(|g| GuardedRange {
                start: g.start,
                size: g.size,
                what: g.what.clone(),
                consequence: g.consequence.clone(),
            })
            .collect(),
        source: d.source.clone(),
    }
}
