//! End-to-end tests of an RTT session against the simulated firmware, with simulated time.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dseg_rtt::clock::ManualClock;
use dseg_rtt::flat::FlatMemory;
use dseg_rtt::layout::Mode;
use dseg_rtt::locate::Locate;
use dseg_rtt::log::{Limits, RttLog};
use dseg_rtt::query::Query;
use dseg_rtt::session::{Action, RttSession, SessionConfig, Trigger};
use dseg_rtt::sim::{self, DemoFirmware, Scenario};
use dseg_rtt::summary::SummaryOptions;
use dseg_rtt::{Kind, Level};

/// Unix time the simulated clock starts at.
const T0: u64 = 1_766_000_000_000_000;

struct Bench {
    ram: FlatMemory,
    fw: DemoFirmware,
    clock: ManualClock,
    session: RttSession,
    t: u64,
}

impl Bench {
    fn new(scenario: Scenario, config: SessionConfig) -> Self {
        let clock = ManualClock::new(T0);
        let session = RttSession::new(config, RttLog::new()).with_clock(Arc::new(clock.clone()));
        Self {
            ram: FlatMemory::new(u64::from(sim::RAM_START), sim::RAM_SIZE as usize),
            fw: DemoFirmware::new(scenario, 7),
            clock,
            session,
            t: 0,
        }
    }

    /// Runs firmware and host for `micros`, polling every `step`.
    fn run(&mut self, micros: u64, step: u64) {
        let end = self.t + micros;
        while self.t < end {
            self.t += step;
            self.clock.set(T0 + self.t);
            self.fw.run_until(&mut self.ram, self.t);
            self.session.poll(&mut self.ram);
        }
    }

    fn query(&self, q: &str) -> Vec<dseg_rtt::Record> {
        self.session
            .log()
            .query(&Query::parse(q).unwrap(), Limits::unlimited())
            .records
    }
}

fn scan() -> SessionConfig {
    SessionConfig::new(Locate::Scan(vec![sim::ram()]))
}

#[test]
fn decodes_every_channel_with_levels_terminals_and_cbor() {
    let mut b = Bench::new(Scenario::Demo, scan());
    b.run(9_000_000, 2_000);
    let log = b.session.log();

    let attached = b.query("kind:event /attached/");
    assert_eq!(attached.len(), 1);
    assert!(
        attached[0].text.contains("2 up and 1 down"),
        "{}",
        attached[0].text
    );

    let banner = b.query("ch:0 /demo firmware/");
    assert_eq!(
        banner[0]
            .styled
            .as_deref()
            .map(|s| s.starts_with("\x1b[1;32m")),
        Some(true)
    );

    let motor = b.query("module:motor level:debug");
    assert!(motor.len() > 50, "{}", motor.len());
    assert!(motor[0].target_time.is_some());

    let terminal1 = b.query("term:1");
    assert_eq!(terminal1.len(), 1);
    assert_eq!(terminal1[0].text, "ERROR: temperature sensor lost");
    assert_eq!(terminal1[0].level, Some(Level::Error));

    let cbor = b.query("ch:1");
    assert!(cbor.len() > 100, "{}", cbor.len());
    assert!(cbor.iter().all(|r| r.kind == Kind::Cbor));
    assert!(cbor[5].value.as_ref().unwrap()["rpm"].is_u64());

    let errors = b.query("level:error module:i2c1");
    assert!(errors.len() > 20, "{}", errors.len());
    // Nothing was lost: a host polling every 2 ms keeps up.
    assert_eq!(b.fw.dropped, [0, 0]);
    assert!(b.query("kind:gap").is_empty());
    assert_eq!(
        log.channel_names().get(&1).map(String::as_str),
        Some("Telemetry-CBOR")
    );
    let channels = b.session.channels();
    assert_eq!(channels.len(), 3);
    assert_eq!(channels[1].format, Some(dseg_rtt::decode::Format::Cbor));
}

#[test]
fn survives_a_fault_and_reset_and_marks_the_gap() {
    let mut b = Bench::new(Scenario::Demo, scan());
    b.run(14_000_000, 2_000);
    let boots = b.query("/demo firmware/");
    assert_eq!(boots.len(), 2, "both boots were seen");
    let gaps = b.query("kind:gap");
    assert!(!gaps.is_empty());
    assert!(
        gaps[0].text.contains("lost") || gaps[0].text.contains("re-initialized"),
        "{}",
        gaps[0].text
    );
    // The lines that led up to the fault are one query away.
    let before = b.query("before:fault,1s level:error -/fault/i");
    assert!(before.iter().all(|r| r.module.as_deref() == Some("i2c1")));
    assert!(before.len() > 10, "{}", before.len());
    assert_eq!(b.session.stats().attaches, 2);
}

#[test]
fn a_reset_inside_one_poll_interval_is_still_caught() {
    let mut b = Bench::new(Scenario::Steady, scan());
    b.run(500_000, 5_000);
    // Reset and boot again between two polls: the control block never looks missing.
    b.session
        .send(&mut b.ram, 0, b"reset\n", Duration::ZERO)
        .unwrap();
    b.t += 100_000;
    b.clock.set(T0 + b.t);
    b.fw.run_until(&mut b.ram, b.t);
    assert_eq!(b.fw.boots(), 2);
    b.session.poll(&mut b.ram);
    let gaps = b.query("kind:gap /re-initialized/");
    assert_eq!(gaps.len(), 1);
    assert_eq!(b.session.stats().reinits, 1);
    b.run(50_000, 5_000);
    assert_eq!(b.query("/demo firmware/").len(), 2);
}

#[test]
fn the_shell_answers_on_the_down_channel_and_sends_are_logged() {
    let mut b = Bench::new(Scenario::Steady, scan());
    b.run(200_000, 2_000);
    let sent = b
        .session
        .send(&mut b.ram, 0, b"rpm 2400\n", Duration::ZERO)
        .unwrap();
    assert_eq!(sent, 9);
    b.run(100_000, 2_000);
    assert_eq!(b.fw.commands, ["rpm 2400"]);
    assert_eq!(b.query("/rpm target set to 2400/").len(), 1);
    let sent = b.query("kind:sent");
    assert_eq!(sent[0].text, "rpm 2400");
    assert_eq!(sent[0].channel, Some(0));
}

#[test]
fn block_mode_loses_nothing_and_skip_mode_reports_full_buffers() {
    // A slow host: one poll a second.
    let mut skip = Bench::new(Scenario::Demo, scan());
    skip.run(11_000_000, 1_000_000);
    assert!(
        skip.fw.dropped[0] > 0,
        "skip mode drops when the host is slow"
    );
    let full = skip.query("kind:gap /% full/ ch:0");
    assert!(!full.is_empty());
    assert!(
        full.windows(2)
            .all(|w| w[1].host_time_us - w[0].host_time_us >= 1_000_000)
    );

    let mut config = scan();
    config.up_mode = Some(Mode::BlockIfFull);
    let mut block = Bench::new(Scenario::Demo, config);
    // Attach early, before any buffer fills in the firmware's default skip mode.
    block.run(10_000, 10_000);
    block.run(11_000_000, 1_000_000);
    assert_eq!(block.fw.dropped, [0, 0], "block mode loses nothing");
    let channels = block.session.channels();
    assert!(
        channels
            .iter()
            .filter(|c| c.direction == dseg_rtt::layout::Direction::Up)
            .all(|c| c.mode == Mode::BlockIfFull)
    );
    block.session.detach(&mut block.ram);
    let flags = block.ram.word(u64::from(sim::CONTROL_BLOCK) + 24 + 20);
    assert_eq!(
        Mode::from_flags(flags),
        Mode::NoBlockSkip,
        "detach restores the mode"
    );
}

#[test]
fn triggers_halt_mark_and_stop() {
    let halted = Arc::new(Mutex::new(0));
    let h = halted.clone();
    let clock = ManualClock::new(T0);
    let mut session = RttSession::new(scan(), RttLog::new())
        .with_clock(Arc::new(clock.clone()))
        .with_halt_hook(Box::new(move || {
            *h.lock().unwrap() += 1;
            Ok(())
        }));
    session.add_trigger(Trigger::new(Query::parse("level:error").unwrap(), Action::Halt).once());
    session.add_trigger(Trigger::new(
        Query::parse("/heartbeat/").unwrap(),
        Action::Marker,
    ));
    session.add_trigger(
        Trigger::new(
            Query::parse("/sensor lost/").unwrap(),
            Action::Stop { success: false },
        )
        .once(),
    );
    let mut ram = FlatMemory::new(u64::from(sim::RAM_START), sim::RAM_SIZE as usize);
    let mut fw = DemoFirmware::new(Scenario::Demo, 3);
    let mut stop = None;
    let mut t = 0;
    while t < 9_000_000 && stop.is_none() {
        t += 2_000;
        clock.set(T0 + t);
        fw.run_until(&mut ram, t);
        stop = session.poll(&mut ram).stop();
    }
    assert_eq!(stop, Some(false), "the failure trigger stopped the run");
    assert!((8_000_000..8_100_000).contains(&t), "{t}");
    assert_eq!(*halted.lock().unwrap(), 1, "the halt trigger fired once");
    let log = session.log();
    let triggers = log.query(&Query::parse("kind:trigger").unwrap(), Limits::unlimited());
    assert!(triggers.total >= 9, "{}", triggers.total);
    let halt_events = log.query(
        &Query::parse("/core halted by trigger/").unwrap(),
        Limits::unlimited(),
    );
    assert_eq!(halt_events.total, 1);
}

#[test]
fn a_stop_trigger_fires_once_when_many_records_match_at_once() {
    let mut b = Bench::new(Scenario::Demo, scan());
    while !b.session.is_attached() {
        b.run(2_000, 2_000);
    }
    b.session.add_trigger(Trigger::new(
        Query::parse("kind:text").unwrap(),
        Action::Stop { success: true },
    ));
    // Half a second of output arrives between two polls, as when a viewer starts.
    b.t += 500_000;
    b.clock.set(T0 + b.t);
    b.fw.run_until(&mut b.ram, b.t);
    let report = b.session.poll(&mut b.ram);
    assert!(report.records.end - report.records.start > 1);
    assert_eq!(report.stop(), Some(true));
    assert_eq!(report.fired.len(), 1);
    assert_eq!(b.query("kind:trigger").len(), 1);
}

#[test]
fn summaries_explain_what_changed() {
    let mut b = Bench::new(Scenario::Demo, scan());
    b.run(10_500_000, 5_000);
    let s = b.session.log().summary(&SummaryOptions::default());
    assert!(
        s.changes
            .iter()
            .any(|c| c.level == Some(Level::Error) && c.after_per_s >= 30.0),
        "{:#?}",
        s.changes
    );
    assert!(
        s.headline.contains("Error lines went from 0 to"),
        "{}",
        s.headline
    );
    assert_eq!(
        s.top_problems[0].template,
        "<err> i2c1: timeout on addr #, retry #"
    );
    assert!(
        s.new_messages
            .iter()
            .any(|m| m.template.contains("timeout"))
    );
}

#[test]
fn readers_on_other_threads_resume_from_cursors() {
    let mut b = Bench::new(Scenario::Steady, scan());
    let log = b.session.log().clone();
    let reader = std::thread::spawn(move || {
        let mut cursor = 0;
        let mut seqs = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while seqs.len() < 300 && std::time::Instant::now() < deadline {
            let page = log.read(cursor, None, Limits::default());
            seqs.extend(page.records.iter().map(|r| r.seq));
            cursor = page.next_cursor;
            std::thread::sleep(Duration::from_micros(200));
        }
        seqs
    });
    b.run(12_000_000, 2_000);
    let seqs = reader.join().unwrap();
    assert!(seqs.len() >= 300, "{}", seqs.len());
    assert!(
        seqs.windows(2).all(|w| w[1] == w[0] + 1),
        "no gaps or repeats"
    );
}
