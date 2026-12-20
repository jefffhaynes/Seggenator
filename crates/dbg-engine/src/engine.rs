//! The engine: the registry of probes and open sessions.

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use dbg_core::sim::{SharedSim, SimTarget};
use dbg_core::target::{self, AttachOptions, Target};
use tokio::sync::{broadcast, oneshot};

use crate::error::{Error, Result};
use crate::session::{Session, SessionInner};
use crate::types::*;
use crate::worker::{AttachSetup, BoxProbe, Context, Shared};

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
    /// Chip name to use instead of detection, such as `nRF52840`.
    pub chip: Option<String>,
    /// SWD clock in Hz; `None` uses the probe's default.
    pub clock_hz: Option<u32>,
    /// Hold reset while connecting, for firmware that disables the debug pins.
    pub connect_under_reset: bool,
    /// Halt every core after attaching.
    pub halt: bool,
    /// Halt a core when it takes any fault (vector catch), so that the fault shows up as
    /// [`HaltReason::Fault`] with the faulting state intact. Turn it off for firmware that
    /// relies on its own fault handlers running.
    pub catch_faults: bool,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            chip: None,
            clock_hz: None,
            connect_under_reset: false,
            halt: false,
            catch_faults: true,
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

#[derive(Debug)]
pub(crate) struct EngineInner {
    config: EngineConfig,
    events: broadcast::Sender<Event>,
    registry: Mutex<Registry>,
}

#[derive(Debug, Default)]
struct Registry {
    simulators: BTreeMap<ProbeId, SharedSim>,
    sessions: BTreeMap<SessionId, Session>,
    /// Probes with an open (or opening) session.
    open: BTreeMap<ProbeId, SessionId>,
    next_session: u32,
    next_simulator: u32,
}

impl EngineInner {
    fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Removes a closed session.
    pub(crate) fn forget(&self, session: SessionId, probe: &ProbeId) {
        let mut registry = self.registry();
        registry.sessions.remove(&session);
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
    /// Use [`SimTarget::free_running`] for a core that keeps running when resumed. The
    /// simulated chip has 512 KiB of flash at 0, 128 KiB of RAM at `0x2000_0000`, and 16
    /// bytes of guarded "option bytes" at `0x1FFF_C000` for exercising the irreversible-write
    /// guard.
    pub fn add_simulator(&self, sim: SimTarget) -> Simulator {
        let mut registry = self.inner.registry();
        let id = ProbeId(format!("sim-{}", registry.next_simulator));
        registry.next_simulator += 1;
        let sim = SharedSim::new(sim);
        registry.simulators.insert(id.clone(), sim.clone());
        Simulator { id, sim }
    }

    /// Every probe the engine can open: simulators, then USB probes.
    pub async fn probes(&self) -> Result<Vec<ProbeDescriptor>> {
        let mut list: Vec<ProbeDescriptor> = {
            let registry = self.inner.registry();
            registry
                .simulators
                .keys()
                .map(|id| ProbeDescriptor {
                    id: id.clone(),
                    name: "Simulated probe".into(),
                    kind: ProbeKind::Simulated,
                    vendor_id: None,
                    product_id: None,
                    serial_number: None,
                    location: None,
                    session: registry.open.get(id).copied(),
                })
                .collect()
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
        let id = {
            let mut registry = self.inner.registry();
            if let Some(&session) = registry.open.get(probe) {
                return Err(Error::ProbeBusy {
                    probe: probe.clone(),
                    session,
                });
            }
            registry.next_session += 1;
            let id = SessionId(registry.next_session);
            registry.open.insert(probe.clone(), id);
            id
        };
        let result = self.start(id, descriptor, options).await;
        if result.is_err() {
            self.inner.forget(id, probe);
        }
        result
    }

    fn open_probe(&self, descriptor: &ProbeDescriptor) -> Result<(BoxProbe, &'static str)> {
        match descriptor.kind {
            ProbeKind::Simulated => {
                let sim = self
                    .inner
                    .registry()
                    .simulators
                    .get(&descriptor.id)
                    .cloned()
                    .ok_or_else(|| Error::ProbeNotFound(descriptor.id.clone()))?;
                Ok((Box::new(sim), "simulator"))
            }
            #[cfg(feature = "usb")]
            ProbeKind::CmsisDap => crate::usb::open(descriptor).map(|p| (p, "CMSIS-DAP")),
            _ => Err(Error::Unsupported(format!(
                "opening {:?} probes is not available in this build",
                descriptor.kind
            ))),
        }
    }

    async fn start(
        &self,
        id: SessionId,
        descriptor: ProbeDescriptor,
        options: SessionOptions,
    ) -> Result<Session> {
        let (probe, protocol) = self.open_probe(&descriptor)?;
        let simulated = descriptor.kind == ProbeKind::Simulated;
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
        let poll = self.inner.config.poll_interval;
        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name(format!("dbg-session-{id}"))
            .spawn(move || {
                let attached = attach(probe, protocol, simulated, &options);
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
                };
                if let Err(e) = ctx.setup(&setup) {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
                if ready_tx.send(Ok((probe_info, info))).is_err() {
                    return;
                }
                ctx.run(jobs_rx, poll);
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
    protocol: &str,
    simulated: bool,
    options: &SessionOptions,
) -> Result<(Target<BoxProbe>, ProbeInfo, TargetInfo)> {
    let raw = probe.info()?;
    let caps = raw.capabilities;
    use dbg_core::proto::Capabilities as C;
    let probe_info = ProbeInfo {
        firmware: Some(format!(
            "{}.{}.{}",
            raw.firmware.major, raw.firmware.minor, raw.firmware.patch
        )),
        protocol: protocol.to_owned(),
        capabilities: ProbeCapabilities {
            swd: caps.contains(C::SWD),
            jtag: caps.contains(C::JTAG),
            swo: caps.contains(C::SWO),
            target_voltage: caps.contains(C::VOLTAGE_SENSE),
            target_power: caps.contains(C::TARGET_POWER),
            probe_side_rtt: false,
        },
        clock_hz: None,
    };
    let attach_options = AttachOptions {
        clock_hz: options.clock_hz,
        chip: options.chip.clone(),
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
    }
}
