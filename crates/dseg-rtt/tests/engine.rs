//! RTT on a real engine session: the engine's simulated probe and target, with the demo
//! firmware writing target RAM on its own thread while RTT polls through the engine.

#![cfg(feature = "engine")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dseg_engine::sim::{SharedSim, SimTarget};
use dseg_engine::{Engine, EngineConfig, SessionOptions};
use dseg_rtt::engine::{block_on, locate, start};
use dseg_rtt::log::{Limits, RttLog};
use dseg_rtt::query::Query;
use dseg_rtt::session::{Action, SessionConfig, Trigger};
use dseg_rtt::sim::{DemoFirmware, Scenario};

/// Runs the demo firmware in real time until dropped.
struct Firmware {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<DemoFirmware>>,
}

impl Firmware {
    fn start(sim: SharedSim, scenario: Scenario) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut fw = DemoFirmware::new(scenario, 11);
            let start = Instant::now();
            while !flag.load(Ordering::Relaxed) {
                let t = start.elapsed().as_micros() as u64 + 1;
                fw.run_until(&mut *sim.lock(), t);
                std::thread::sleep(Duration::from_millis(1));
            }
            fw
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }

    fn finish(mut self) -> DemoFirmware {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap()
    }
}

fn wait_until(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn rtt_runs_beside_other_clients_and_survives_a_reset() {
    let engine = Engine::new(EngineConfig {
        usb: false,
        ..Default::default()
    });
    let simulator = engine.add_simulator(SimTarget::free_running());
    let session = block_on(engine.open(&simulator.id, SessionOptions::default())).unwrap();
    let firmware = Firmware::start(simulator.sim.clone(), Scenario::Steady);

    let how = locate(session.target(), None);
    let config = SessionConfig::new(how);
    let service = start(&session, config, RttLog::new());
    service.add_trigger(Trigger::new(Query::parse("/HardFault/").unwrap(), Action::Halt).once());
    let log = service.log().clone();

    wait_until("RTT to attach", Duration::from_secs(5), || {
        service.status().attached
    });
    wait_until("telemetry", Duration::from_secs(5), || {
        log.query(
            &Query::parse("ch:1 kind:cbor").unwrap(),
            Limits::unlimited(),
        )
        .total
            > 5
    });

    // Another client reads memory through the same session while RTT polls.
    let words = block_on(session.read_memory(0x2000_0400, 16)).unwrap();
    assert_eq!(&words[..10], b"SEGGER RTT");

    // The shell answers on the down channel.
    assert_eq!(service.send(0, b"status\n", Duration::from_secs(1)), Ok(7));
    let reply = log.wait_for(
        0,
        &Query::parse("/^> uptime=/").unwrap(),
        Duration::from_secs(5),
    );
    assert!(reply.is_some(), "the shell answered");

    // Fault on purpose: the trigger halts the core through the engine, then the firmware
    // resets and RTT attaches again.
    service.send(0, b"fault\n", Duration::from_secs(1)).unwrap();
    let fault = log.wait_for(
        0,
        &Query::parse("/HardFault/").unwrap(),
        Duration::from_secs(5),
    );
    assert!(fault.is_some());
    wait_until("the halt", Duration::from_secs(5), || {
        simulator.sim.lock().is_halted()
    });
    wait_until("the second boot", Duration::from_secs(5), || {
        log.query(
            &Query::parse("/demo firmware/").unwrap(),
            Limits::unlimited(),
        )
        .total
            == 2
    });
    let gaps = log.query(&Query::parse("kind:gap").unwrap(), Limits::unlimited());
    assert!(gaps.total >= 1, "the reset left a gap on the timeline");
    assert_eq!(service.status().stats.attaches, 2);

    service.stop();
    let fw = firmware.finish();
    assert_eq!(fw.commands, ["status", "fault"]);
    session.close();
}
