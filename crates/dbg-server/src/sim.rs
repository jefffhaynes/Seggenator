//! A simulated target to try the server without hardware: the engine's simulated
//! Cortex-M4F, with demo firmware that writes RTT logs into its RAM in real time and, in
//! the demo scenario, hard-faults and resets every twelve seconds.
//!
//! ```no_run
//! # async fn demo() {
//! let demo = dbg_server::sim::Demo::start(dbg_server::sim::Scenario::Demo);
//! let server = dbg_server::Server::new(demo.engine.clone(), Default::default());
//! # }
//! ```

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dbg_engine::sim::{SharedSim, SimTarget};
use dbg_engine::{Engine, EngineConfig, Simulator};
use dbg_rtt::sim::DemoFirmware;

pub use dbg_rtt::sim::Scenario;

/// An engine with one simulated probe and target running demo firmware. The firmware stops
/// when this is dropped.
#[derive(Debug)]
pub struct Demo {
    /// The engine; it does not look for USB probes.
    pub engine: Engine,
    /// The simulated probe, and direct access to its target for tests.
    pub simulator: Simulator,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Demo {
    /// Starts the engine, the simulated target and its firmware.
    pub fn start(scenario: Scenario) -> Demo {
        Self::with_engine(
            Engine::new(EngineConfig {
                usb: false,
                ..Default::default()
            }),
            scenario,
        )
    }

    /// Adds the simulated target to an existing engine, which may also find real probes.
    pub fn with_engine(engine: Engine, scenario: Scenario) -> Demo {
        let simulator = engine.add_simulator(SimTarget::free_running());
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let sim = simulator.sim.clone();
        let thread = std::thread::Builder::new()
            .name("demo-firmware".into())
            .spawn(move || run_firmware(&sim, scenario, &flag))
            .ok();
        Demo {
            engine,
            simulator,
            stop,
            thread,
        }
    }
}

/// The demo firmware's vector table, at the start of flash: initial stack pointer, then
/// the handlers for reset, NMI, HardFault, MemManage, BusFault and UsageFault. There is no
/// code behind them; they give the core plausible addresses to be at.
const VECTOR_TABLE: [u32; 7] = [
    0x2002_0000,
    0x0000_0201,
    0x0000_0241,
    0x0000_0251,
    0x0000_0261,
    0x0000_0271,
    0x0000_0281,
];
/// Where the firmware's division by zero happens, as its fault message reports.
const FAULTING_PC: u32 = 0x0000_1A2C;
const AIRCR: u32 = 0xE000_ED0C;
const AIRCR_SYSRESETREQ: u32 = (0x05FA << 16) | (1 << 2);
const CFSR: u32 = 0xE000_ED28;
const CFSR_DIVBYZERO: u32 = 1 << 25;
const HFSR: u32 = 0xE000_ED2C;
const HFSR_FORCED: u32 = 1 << 30;
const HARD_FAULT: u16 = 3;

/// Runs the demo firmware against the simulated target until `stop` is set.
///
/// Firmware time advances only while the core runs, so a halted core logs nothing, as on
/// a real board. When the firmware hard-faults, the core takes a HardFault escalated from
/// a UsageFault (DIVBYZERO), which halts it if a debugger has set vector catch; when the
/// firmware's watchdog fires, the chip resets.
fn run_firmware(sim: &SharedSim, scenario: Scenario, stop: &AtomicBool) {
    let mut firmware = DemoFirmware::new(scenario, 7);
    {
        let mut target = sim.lock();
        for (i, word) in VECTOR_TABLE.iter().enumerate() {
            target.poke(4 * i as u32, *word);
        }
        target.bus_write(AIRCR, AIRCR_SYSRESETREQ);
    }
    let mut clock = 1;
    let mut last = Instant::now();
    let mut in_fault = false;
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(2));
        let now = Instant::now();
        let elapsed = now - last;
        last = now;
        let mut target = sim.lock();
        if target.is_halted() {
            continue;
        }
        clock += elapsed.as_micros() as u64;
        firmware.run_until(&mut *target, clock);
        match (in_fault, firmware.in_fault()) {
            (false, true) => {
                target.raise_fault(HARD_FAULT, FAULTING_PC, CFSR_DIVBYZERO, HFSR_FORCED);
            }
            (true, false) => {
                target.bus_write(AIRCR, AIRCR_SYSRESETREQ);
                // A system reset clears the fault status registers.
                target.poke(CFSR, 0);
                target.poke(HFSR, 0);
            }
            _ => {}
        }
        in_fault = firmware.in_fault();
    }
}

impl Drop for Demo {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
