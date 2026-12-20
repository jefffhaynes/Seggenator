//! A simulated target to try the server without hardware: the engine's simulated
//! Cortex-M4F, with demo firmware that writes RTT logs into its RAM in real time.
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

use dbg_engine::sim::SimTarget;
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
            .spawn(move || {
                let mut firmware = DemoFirmware::new(scenario, 7);
                let start = Instant::now();
                while !flag.load(Ordering::Relaxed) {
                    let t = start.elapsed().as_micros() as u64 + 1;
                    firmware.run_until(&mut *sim.lock(), t);
                    std::thread::sleep(Duration::from_millis(2));
                }
            })
            .ok();
        Demo {
            engine,
            simulator,
            stop,
            thread,
        }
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
