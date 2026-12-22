//! End-to-end tests of the engine against the simulator.

use std::time::Duration;

use dseg_engine::sim::SimTarget;
use dseg_engine::{
    CoreId, Engine, EngineConfig, Error, EventKind, FaultKind, HaltReason, MemoryKind, Register,
    ResetKind, RunState, Session, SessionOptions, Simulator, WatchKind,
};

const CORE: CoreId = CoreId(0);
const WAIT: Duration = Duration::from_secs(2);

fn engine() -> Engine {
    Engine::new(EngineConfig {
        usb: false,
        poll_interval: Duration::from_millis(2),
        ..Default::default()
    })
}

async fn open(engine: &Engine) -> (Simulator, Session) {
    let sim = engine.add_simulator(SimTarget::free_running());
    let session = engine
        .open(&sim.id, SessionOptions::default())
        .await
        .unwrap();
    (sim, session)
}

#[tokio::test]
async fn open_describes_the_target_and_its_cores() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    let target = session.target();
    assert_eq!(target.chip, "Simulated Cortex-M4F");
    assert_eq!(target.cores.len(), 1);
    let core = &target.cores[0];
    assert_eq!(core.core_type, "Cortex-M4");
    assert_eq!(core.arch, "armv7e-m");
    assert!(core.has_fpu);
    assert_eq!((core.breakpoints, core.watchpoints), (6, 4));
    assert!(core.registers.contains(&"s31".parse().unwrap()));
    assert!(
        target
            .memory
            .iter()
            .any(|m| m.kind == MemoryKind::Ram && m.start == 0x2000_0000)
    );

    let probes = engine.probes().await.unwrap();
    assert_eq!(probes[0].id, sim.id);
    assert_eq!(probes[0].session, Some(session.id()));
    let state = session.state();
    assert!(state.attached);
    assert_eq!(state.cores[0].run, RunState::Running);
}

#[tokio::test]
async fn a_probe_has_one_session_at_a_time() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    let err = engine
        .open(&sim.id, SessionOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::ProbeBusy { .. }), "{err:?}");
    assert_eq!(err.code(), "probe_busy");
    assert!(err.hint().unwrap().contains(&session.id().to_string()));
    assert!(engine.session(session.id()).is_some());

    session.close();
    assert!(matches!(
        session.halt(CORE).await,
        Err(Error::SessionClosed)
    ));
    assert!(engine.session(session.id()).is_none());
    let again = engine
        .open(&sim.id, SessionOptions::default())
        .await
        .unwrap();
    assert_ne!(again.id(), session.id());
}

#[tokio::test]
async fn halt_step_resume_report_their_reasons() {
    let engine = engine();
    let (_sim, session) = open(&engine).await;
    let mut events = engine.subscribe();

    let halted = session.halt(CORE).await.unwrap();
    assert_eq!(halted.run, RunState::Halted);
    assert_eq!(halted.halt_reason, Some(HaltReason::Request));
    session
        .write_register(CORE, Register::PC, 0x100)
        .await
        .unwrap();
    let stepped = session.step(CORE).await.unwrap();
    assert_eq!(stepped.halt_reason, Some(HaltReason::Step));
    assert_eq!(stepped.pc, Some(0x102));
    let resumed = session.resume(CORE).await.unwrap();
    assert_eq!(resumed.run, RunState::Running);

    let kinds: Vec<EventKind> = std::iter::from_fn(|| events.try_recv().ok())
        .map(|e| e.kind)
        .collect();
    assert!(
        matches!(
            kinds[0],
            EventKind::Halted {
                reason: HaltReason::Request,
                ..
            }
        ),
        "{kinds:?}"
    );
    assert!(matches!(
        kinds[1],
        EventKind::Halted {
            reason: HaltReason::Step,
            pc: Some(0x102),
            ..
        }
    ));
    assert!(matches!(kinds[2], EventKind::Resumed { .. }));
}

#[tokio::test]
async fn breakpoints_halt_the_core_and_are_stepped_over_on_resume() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    let bp = session.set_breakpoint(CORE, 0x0800_0400).await.unwrap();
    assert_eq!(bp.address, 0x0800_0400);
    assert_eq!(session.breakpoints(CORE).await.unwrap(), [bp]);

    assert!(
        !sim.sim.lock().execute_to(0x0800_0300),
        "no breakpoint there"
    );
    assert!(sim.sim.lock().execute_to(0x0800_0400));
    let state = session.wait_for_halt(CORE, WAIT).await.unwrap();
    assert_eq!(
        state.halt_reason,
        Some(HaltReason::Breakpoint {
            address: 0x0800_0400
        })
    );
    assert_eq!(state.pc, Some(0x0800_0400));

    // Resuming steps off the breakpoint first, then runs.
    let resumed = session.resume(CORE).await.unwrap();
    assert_eq!(resumed.run, RunState::Running);
    assert_eq!(sim.sim.lock().core_register(15), 0x0800_0402);
    // The breakpoint is still armed.
    assert!(sim.sim.lock().execute_to(0x0800_0400));
    session.wait_for_halt(CORE, WAIT).await.unwrap();

    assert!(session.clear_breakpoint(CORE, 0x0800_0400).await.unwrap());
    assert!(!session.clear_breakpoint(CORE, 0x0800_0400).await.unwrap());
}

#[tokio::test]
async fn running_out_of_comparators_says_so() {
    let engine = engine();
    let (_sim, session) = open(&engine).await;
    for i in 0..6 {
        session.set_breakpoint(CORE, 0x100 + 4 * i).await.unwrap();
    }
    let err = session.set_breakpoint(CORE, 0x200).await.unwrap_err();
    assert!(
        matches!(err, Error::NoFreeComparator { total: 6, .. }),
        "{err:?}"
    );
    // RAM is beyond FPB revision 1, so a breakpoint there needs no comparator.
    let bp = session.set_breakpoint(CORE, 0x2000_0000).await.unwrap();
    assert_eq!(bp.comparator, None);
    // Elsewhere above 0x2000_0000 neither works.
    let err = session.set_breakpoint(CORE, 0x6000_0000).await.unwrap_err();
    assert!(matches!(
        err,
        Error::NoFreeComparator { .. } | Error::InvalidArgument(_)
    ));
}

#[tokio::test]
async fn ram_breakpoints_beyond_the_fpb_are_software_and_hidden_from_reads() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    let at = 0x2000_0100u64;
    // `nop; bx lr`
    sim.sim.lock().poke(at as u32, 0x4770_BF00);
    let bp = session.set_breakpoint(CORE, at).await.unwrap();
    assert_eq!(bp.comparator, None);
    assert_eq!(sim.sim.lock().peek(at as u32), 0x4770_BE00, "BKPT written");
    assert_eq!(session.breakpoints(CORE).await.unwrap(), [bp]);
    // Reads see the program, not the breakpoint.
    assert_eq!(
        session.read_memory(at - 1, 4).await.unwrap()[1..],
        [0x00, 0xBF, 0x70]
    );
    assert_eq!(session.read_words(at, 1).await.unwrap(), [0x4770_BF00]);

    assert!(sim.sim.lock().execute_to(at as u32));
    let state = session.wait_for_halt(CORE, WAIT).await.unwrap();
    assert_eq!(
        state.halt_reason,
        Some(HaltReason::Breakpoint { address: at })
    );
    // Resuming steps the original instruction, then puts the BKPT back.
    session.resume(CORE).await.unwrap();
    assert_eq!(sim.sim.lock().core_register(15), at as u32 + 2);
    assert_eq!(sim.sim.lock().peek(at as u32), 0x4770_BE00);

    // A write over it changes the instruction the breakpoint keeps, and keeps it armed.
    session.write_memory(at, vec![0x01, 0x20]).await.unwrap();
    assert_eq!(sim.sim.lock().peek(at as u32), 0x4770_BE00);
    assert_eq!(session.read_memory(at, 2).await.unwrap(), [0x01, 0x20]);

    assert!(session.clear_breakpoint(CORE, at).await.unwrap());
    assert_eq!(
        sim.sim.lock().peek(at as u32),
        0x4770_2001,
        "program restored"
    );
    assert!(session.breakpoints(CORE).await.unwrap().is_empty());
}

/// Start-up code copies functions that run from RAM into place after every reset, over
/// any software breakpoint in them. The engine arms such a breakpoint again at the next
/// halt when the same instruction was copied back, and forgets it when anything else was.
#[tokio::test]
async fn ram_breakpoints_overwritten_by_the_firmware_are_rearmed_or_forgotten() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    let at = 0x2000_0100u64;
    let other = 0x2000_0180u64;
    {
        let mut sim = sim.sim.lock();
        // `nop; bx lr` at both.
        sim.poke(at as u32, 0x4770_BF00);
        sim.poke(other as u32, 0x4770_BF00);
    }
    let bp = session.set_breakpoint(CORE, at).await.unwrap();
    session.set_breakpoint(CORE, other).await.unwrap();
    session.resume(CORE).await.unwrap();
    {
        // While it runs, the firmware copies the same code over the first breakpoint and
        // puts data over the second.
        let mut sim = sim.sim.lock();
        sim.poke(at as u32, 0x4770_BF00);
        sim.poke(other as u32, 0x1234_5678);
    }
    // Reads while it runs show what is there.
    assert_eq!(session.read_words(other, 1).await.unwrap(), [0x1234_5678]);
    session.halt(CORE).await.unwrap();
    assert_eq!(sim.sim.lock().peek(at as u32), 0x4770_BE00, "armed again");
    assert_eq!(sim.sim.lock().peek(other as u32), 0x1234_5678, "data kept");
    assert_eq!(session.breakpoints(CORE).await.unwrap(), [bp]);
    assert_eq!(session.read_words(at, 1).await.unwrap(), [0x4770_BF00]);
}

#[tokio::test]
async fn closing_the_session_removes_software_breakpoints() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    sim.sim.lock().poke(0x2000_0200, 0x4770_BF00);
    session.set_breakpoint(CORE, 0x2000_0202).await.unwrap();
    assert_eq!(sim.sim.lock().peek(0x2000_0200), 0xBE00_BF00);
    session.close_and_wait(WAIT).await.unwrap();
    assert_eq!(sim.sim.lock().peek(0x2000_0200), 0x4770_BF00);
}

#[tokio::test]
async fn a_bkpt_in_the_firmware_is_stepped_past() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    let at = 0x0800_0600u32;
    // `bkpt #0xAB` (a semihosting call, say), then `nop`.
    sim.sim.lock().poke(at, 0xBF00_BEAB);
    sim.sim.lock().execute_bkpt(at);
    let state = session.wait_for_halt(CORE, WAIT).await.unwrap();
    assert_eq!(state.pc, Some(u64::from(at)));
    // A step would execute the BKPT and halt on it again; it moves past it instead.
    let stepped = session.step(CORE).await.unwrap();
    assert_eq!(stepped.pc, Some(u64::from(at) + 2));
    assert_eq!(stepped.halt_reason, Some(HaltReason::Step));
}

#[tokio::test]
async fn a_semihosting_call_is_stepped_past_as_failed() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    let at = 0x0800_0600u32;
    // `bkpt #0xAB`, then `nop`, with SYS_OPEN (0x01) in R0.
    {
        let mut sim = sim.sim.lock();
        sim.poke(at, 0xBF00_BEAB);
        sim.set_core_register(0, 0x01);
        sim.execute_bkpt(at);
    }
    session.wait_for_halt(CORE, WAIT).await.unwrap();
    session.step(CORE).await.unwrap();
    // Not serviced: R0, the call's result, says it failed, rather than handle 1.
    assert_eq!(sim.sim.lock().core_register(0), u32::MAX);

    // Any other BKPT leaves R0 alone.
    {
        let mut sim = sim.sim.lock();
        sim.poke(at, 0xBF00_BE01);
        sim.set_core_register(0, 0x01);
        sim.execute_bkpt(at);
    }
    session.wait_for_halt(CORE, WAIT).await.unwrap();
    session.step(CORE).await.unwrap();
    assert_eq!(sim.sim.lock().core_register(0), 0x01);
}

#[tokio::test]
async fn faults_halt_the_core_and_decode() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    {
        let mut sim = sim.sim.lock();
        // Vector table at 0 with a UsageFault handler, and a main stack.
        sim.poke(6 * 4, 0x0000_0601);
        sim.set_core_register(17, 0x2000_1000);
        sim.set_core_register(16, 1 << 24);
        sim.raise_fault(6, 0x0000_0412, 1 << 25, 0);
    }
    let state = session.wait_for_halt(CORE, WAIT).await.unwrap();
    assert_eq!(
        state.halt_reason,
        Some(HaltReason::Fault {
            fault: FaultKind::UsageFault
        })
    );
    let report = session.diagnose_fault(CORE).await.unwrap();
    assert_eq!(report.fault, Some(FaultKind::UsageFault));
    assert_eq!(report.causes[0].name, "DIVBYZERO");
    let frame = report.frame.unwrap();
    assert_eq!(frame.pc, 0x0000_0412);
    assert_eq!(frame.address, 0x2000_0FE0);
    assert_eq!(frame.sp_before, 0x2000_1000);
    assert!(report.summary.contains("DIVBYZERO"), "{}", report.summary);
    assert!(report.summary.contains("0x00000412"), "{}", report.summary);
}

#[tokio::test]
async fn lockup_is_reported_as_a_stop() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    sim.sim.lock().lock_up();
    let state = session.wait_for_halt(CORE, WAIT).await.unwrap();
    assert_eq!(state.run, RunState::LockedUp);
    assert_eq!(state.halt_reason, Some(HaltReason::Lockup));
    let report = session.diagnose_fault(CORE).await.unwrap();
    assert!(report.locked_up);
    assert!(
        report.summary.starts_with("The core is locked up"),
        "{}",
        report.summary
    );
}

#[tokio::test]
async fn memory_works_while_the_core_runs() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    sim.sim.lock().poke_bytes(0x2000_0101, b"hello, world");
    assert_eq!(
        session.read_memory(0x2000_0101, 12).await.unwrap(),
        b"hello, world"
    );

    session
        .write_memory(0x2000_0203, vec![1, 2, 3, 4, 5])
        .await
        .unwrap();
    assert_eq!(
        sim.sim.lock().peek_bytes(0x2000_0202, 7),
        [0, 1, 2, 3, 4, 5, 0]
    );

    session
        .write_words(0x2000_0300, vec![0xDEAD_BEEF, 7])
        .await
        .unwrap();
    assert_eq!(
        session.read_words(0x2000_0300, 2).await.unwrap(),
        [0xDEAD_BEEF, 7]
    );
    assert!(matches!(
        session.read_words(0x2000_0302, 1).await,
        Err(Error::InvalidArgument(_))
    ));

    let ranges = session
        .read_memory_ranges(vec![(0x2000_0101, 5), (0x2000_0300, 4)])
        .await
        .unwrap();
    assert_eq!(ranges, [b"hello".to_vec(), vec![0xEF, 0xBE, 0xAD, 0xDE]]);
    assert_eq!(session.state().cores[0].run, RunState::Running);
}

#[tokio::test]
async fn guarded_ranges_need_the_explicit_call() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    let err = session
        .write_memory(0x1FFF_C004, vec![0xCC])
        .await
        .unwrap_err();
    let Error::Guarded { range } = &err else {
        panic!("{err:?}");
    };
    assert_eq!(err.code(), "guarded");
    assert!(err.hint().unwrap().contains(&range.consequence));
    assert_eq!(sim.sim.lock().peek_bytes(0x1FFF_C004, 1), [0]);
    // Word writes are guarded too.
    assert!(matches!(
        session.write_words(0x1FFF_C000, vec![0]).await,
        Err(Error::Guarded { .. })
    ));
    session
        .write_memory_guarded(0x1FFF_C004, vec![0xCC], range.clone())
        .await
        .unwrap();
    assert_eq!(sim.sim.lock().peek_bytes(0x1FFF_C004, 1), [0xCC]);
}

#[tokio::test]
async fn reset_reports_the_reset_vector_catch() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    sim.sim.lock().poke(0, 0x2000_8000);
    sim.sim.lock().poke(4, 0x0000_0201);
    let state = session.reset(ResetKind::Halt).await.unwrap();
    assert_eq!(state.cores[0].halt_reason, Some(HaltReason::ResetCatch));
    assert_eq!(state.cores[0].pc, Some(0x200));
    let sp = session
        .read_registers(CORE, vec![Register::SP])
        .await
        .unwrap();
    assert_eq!(sp[0].value, 0x2000_8000);

    let state = session.reset(ResetKind::Run).await.unwrap();
    assert_eq!(state.cores[0].run, RunState::Running);
    assert_eq!(sim.sim.lock().resets, 2);
}

#[tokio::test]
async fn a_held_reset_lasts_until_the_next_reset_or_resume() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    for halted in [false, true] {
        if halted {
            session.halt(CORE).await.unwrap();
        }
        let state = session.reset(ResetKind::Hold).await.unwrap();
        assert_eq!(state.cores[0].run, RunState::InReset);
        assert!(sim.sim.lock().reset_asserted());
        // Polling does not take the core for one that runs.
        tokio::time::sleep(Duration::from_millis(30)).await;
        let state = session.refresh().await.unwrap();
        assert_eq!(state.cores[0].run, RunState::InReset);
        assert!(session.halt(CORE).await.is_err());

        let mut events = session.subscribe();
        let state = session.resume(CORE).await.unwrap();
        assert_eq!(state.run, RunState::Running);
        assert!(!sim.sim.lock().reset_asserted());
        assert!(!sim.sim.lock().is_halted());
        let event = events.recv().await.unwrap();
        assert_eq!(
            event.kind,
            EventKind::Reset {
                kind: Some(ResetKind::Run)
            }
        );
    }

    session.reset(ResetKind::Hold).await.unwrap();
    let state = session.reset(ResetKind::Halt).await.unwrap();
    assert_eq!(state.cores[0].halt_reason, Some(HaltReason::ResetCatch));
    assert!(!sim.sim.lock().reset_asserted());
}

#[tokio::test]
async fn registers_need_a_halted_core() {
    let engine = engine();
    let (_sim, session) = open(&engine).await;
    let err = session
        .read_registers(CORE, vec![Register::PC])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::NotHalted(CoreId(0))), "{err:?}");
    session.halt(CORE).await.unwrap();
    let s5: Register = "s5".parse().unwrap();
    let control: Register = "control".parse().unwrap();
    session.write_register(CORE, s5, 0x3F80_0000).await.unwrap();
    session.write_register(CORE, control, 2).await.unwrap();
    let all = session.read_all_registers(CORE).await.unwrap();
    assert_eq!(all.len(), 23 + 33);
    assert_eq!(
        all.iter().find(|r| r.register == s5).unwrap().value,
        0x3F80_0000
    );
    assert_eq!(all.iter().find(|r| r.register == control).unwrap().value, 2);
    assert!(
        session
            .write_register(CORE, Register::PC, 1 << 40)
            .await
            .is_err()
    );
    assert!(matches!(
        session.halt(CoreId(3)).await,
        Err(Error::CoreNotFound(CoreId(3)))
    ));
}

#[tokio::test]
async fn watchpoints_take_a_comparator() {
    let engine = engine();
    let (_sim, session) = open(&engine).await;
    let wp = session
        .set_watchpoint(CORE, 0x2000_0010, 4, WatchKind::Write)
        .await
        .unwrap();
    assert_eq!(wp.comparator, 0);
    assert!(
        session
            .set_watchpoint(CORE, 0x2000_0012, 4, WatchKind::Read)
            .await
            .is_err()
    );
    assert_eq!(session.watchpoints(CORE).await.unwrap(), [wp]);
    assert!(session.clear_watchpoint(CORE, 0x2000_0010).await.unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_clients_share_one_session() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    sim.sim.lock().poke_bytes(0x2000_0000, &[0x5A; 256]);
    let tasks: Vec<_> = (0..16)
        .map(|i| {
            let session = session.clone();
            tokio::spawn(async move {
                for _ in 0..20 {
                    let bytes = session.read_memory(0x2000_0000 + i, 16).await.unwrap();
                    assert_eq!(bytes, [0x5A; 16]);
                }
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
}

#[test]
fn blocking_memory_works_from_a_plain_thread() {
    use dseg_core::memory::MemoryAccess;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let engine = engine();
    let (sim, session) = runtime.block_on(open(&engine));
    sim.sim.lock().poke(0x2000_0040, 0x1234_5678);
    let handle = std::thread::spawn(move || {
        let mut mem = session.blocking_memory();
        let word = mem.read_u32(0x2000_0040).unwrap();
        mem.write_bytes(0x2000_0045, b"abc").unwrap();
        word
    });
    assert_eq!(handle.join().unwrap(), 0x1234_5678);
    assert_eq!(sim.sim.lock().peek_bytes(0x2000_0045, 3), b"abc");
}

#[tokio::test]
async fn events_serialize_as_tagged_json() {
    let engine = engine();
    let (_sim, session) = open(&engine).await;
    let mut events = engine.subscribe();
    session.halt(CORE).await.unwrap();
    let event = events.recv().await.unwrap();
    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "halted");
    assert_eq!(json["reason"]["kind"], "request");
    assert_eq!(json["session"], session.id().0);
    let state = serde_json::to_value(session.state()).unwrap();
    assert_eq!(state["cores"][0]["run"], "halted");
    let target = serde_json::to_value(session.target()).unwrap();
    assert_eq!(target["cores"][0]["registers"][15], "pc");
}

#[tokio::test]
async fn simulators_speak_cmsis_dap() {
    let engine = engine();
    let (_sim, session) = open(&engine).await;
    let info = session.probe_info();
    assert_eq!(info.protocol, "CMSIS-DAP 2.1.1");
    assert_eq!(info.firmware.as_deref(), Some("0.1.0"));
    assert!(info.capabilities.swd);
}

/// A recorded session replays through the engine and gives the same answers.
#[tokio::test]
async fn recorded_sessions_replay() {
    let dir = std::env::temp_dir().join(format!("dseg-engine-replay-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("session.dsegrec");

    // Background polling off (a one-hour interval), so the traffic depends only on calls.
    let quiet = || {
        Engine::new(EngineConfig {
            usb: false,
            poll_interval: Duration::from_secs(3600),
            ..Default::default()
        })
    };
    async fn script(session: &Session) -> (Vec<u8>, u64) {
        let bytes = session.read_memory(0x2000_0010, 6).await.unwrap();
        session.halt(CORE).await.unwrap();
        let pc = session
            .read_registers(CORE, vec![Register::PC])
            .await
            .unwrap()[0]
            .value;
        (bytes, pc)
    }

    let engine = quiet();
    let sim = engine.add_simulator(SimTarget::free_running());
    sim.sim.lock().poke_bytes(0x2000_0010, b"replay");
    sim.sim.lock().set_core_register(15, 0x0800_1234);
    let options = SessionOptions {
        record: Some(path.clone()),
        ..Default::default()
    };
    let session = engine.open(&sim.id, options).await.unwrap();
    let recorded = script(&session).await;
    assert_eq!(recorded, (b"replay".to_vec(), 0x0800_1234));

    let recording = dseg_core::recording::Recording::load(&path).unwrap();
    assert!(recording.comments[0].starts_with("probe: sim-0"));
    let engine = quiet();
    let replay = engine.add_replay(recording);
    let session = engine
        .open(&replay, SessionOptions::default())
        .await
        .unwrap();
    assert_eq!(script(&session).await, recorded);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn halts_are_noticed_while_a_reader_keeps_the_worker_busy() {
    use dseg_core::memory::MemoryAccess;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let engine = engine();
    let (sim, session) = open(&engine).await;
    session.set_breakpoint(CORE, 0x0800_0400).await.unwrap();
    // A reader that sends memory reads back to back, as an RTT poller does.
    let stop = Arc::new(AtomicBool::new(false));
    let reader = {
        let stop = stop.clone();
        let session = session.clone();
        std::thread::spawn(move || {
            let mut mem = session.blocking_memory();
            let mut reads = 0u32;
            while !stop.load(Ordering::Relaxed) {
                mem.read_u32(0x2000_0000).unwrap();
                reads += 1;
            }
            reads
        })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(sim.sim.lock().execute_to(0x0800_0400));
    let state = session.wait_for_halt(CORE, WAIT).await;
    stop.store(true, Ordering::Relaxed);
    let reads = reader.join().unwrap();
    let state = state.unwrap();
    assert_eq!(
        state.halt_reason,
        Some(HaltReason::Breakpoint {
            address: 0x0800_0400
        })
    );
    assert!(reads > 0);
}

/// Takes events until one matches, and returns those before it.
async fn events_until(
    events: &mut tokio::sync::broadcast::Receiver<dseg_engine::Event>,
    last: impl Fn(&EventKind) -> bool,
) -> Vec<EventKind> {
    let mut before = Vec::new();
    loop {
        let event = tokio::time::timeout(WAIT, events.recv())
            .await
            .unwrap_or_else(|_| panic!("only saw {before:?}"))
            .unwrap();
        if last(&event.kind) {
            return before;
        }
        before.push(event.kind);
    }
}

#[tokio::test]
async fn a_session_goes_on_when_the_target_gets_its_power_back() {
    for halted in [false, true] {
        let engine = engine();
        let (sim, session) = open(&engine).await;
        session.set_breakpoint(CORE, 0x0800_0400).await.unwrap();
        session
            .set_watchpoint(CORE, 0x2000_0100, 4, WatchKind::Write)
            .await
            .unwrap();
        if halted {
            session.halt(CORE).await.unwrap();
        }
        let mut events = session.subscribe();

        sim.sim.lock().power_off();
        let before =
            events_until(&mut events, |e| matches!(e, EventKind::ContactLost { .. })).await;
        assert!(before.is_empty(), "{before:?}");
        let state = session.state();
        assert!(state.attached, "the probe is still there");
        assert_eq!(state.cores[0].run, RunState::Unreachable);
        assert_eq!(
            (state.cores[0].pc, state.cores[0].halt_reason),
            (None, None)
        );
        for result in [
            session.halt(CORE).await.map(drop),
            session.resume(CORE).await.map(drop),
            session.step(CORE).await.map(drop),
            session.read_memory(0x2000_0000, 4).await.map(drop),
            session
                .read_registers(CORE, vec![Register::PC])
                .await
                .map(drop),
        ] {
            assert!(matches!(result, Err(Error::NoTarget(_))), "{result:?}");
        }

        {
            let mut sim = sim.sim.lock();
            sim.poke(0x4, 0x0800_0201);
            sim.power_on();
            assert!(!sim.debug_power_requested());
        }
        let before = events_until(&mut events, |e| {
            matches!(e, EventKind::Reset { kind: None })
        })
        .await;
        assert!(
            matches!(before[..], [EventKind::ContactRestored]),
            "{before:?}"
        );
        assert_eq!(session.state().cores[0].run, RunState::Running);

        // Its breakpoints, watchpoints and vector catch work again.
        {
            let mut sim = sim.sim.lock();
            assert_ne!(sim.bus_read(0xE000_1028) & 0xF, 0, "watchpoint comparator");
            assert_ne!(sim.bus_read(0xE000_EDFC) & 0x7F0, 0, "vector catch");
            assert!(sim.execute_to(0x0800_0400));
        }
        let state = session.wait_for_halt(CORE, WAIT).await.unwrap();
        assert_eq!(
            state.halt_reason,
            Some(HaltReason::Breakpoint {
                address: 0x0800_0400
            })
        );
        session.read_memory(0x2000_0000, 4).await.unwrap();
        session.close_and_wait(WAIT).await.unwrap();
        assert!(!sim.sim.lock().is_halted());
    }
}

#[tokio::test]
async fn a_short_loss_of_power_shows_as_a_reset() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    session.set_breakpoint(CORE, 0x0800_0400).await.unwrap();
    let mut events = session.subscribe();
    {
        let mut sim = sim.sim.lock();
        sim.power_off();
        sim.power_on();
    }
    let before = events_until(&mut events, |e| {
        matches!(e, EventKind::Reset { kind: None })
    })
    .await;
    assert!(before.is_empty(), "{before:?}");
    assert!(sim.sim.lock().execute_to(0x0800_0400));
    session.wait_for_halt(CORE, WAIT).await.unwrap();
}

#[tokio::test]
async fn a_garbled_transfer_does_not_end_the_contact() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    session.set_breakpoint(CORE, 0x0800_0400).await.unwrap();

    // While the core runs. It halts at the breakpoint before the next poll, which finds it.
    let mut events = session.subscribe();
    {
        let mut sim = sim.sim.lock();
        sim.garble_wire();
        assert!(sim.execute_to(0x0800_0400));
    }
    let before = events_until(&mut events, |e| matches!(e, EventKind::Halted { .. })).await;
    assert!(before.is_empty(), "{before:?}");
    assert_eq!(
        session.state().cores[0].halt_reason,
        Some(HaltReason::Breakpoint {
            address: 0x0800_0400
        })
    );

    // While it is halted nothing shows, and the halt stays as it was.
    sim.sim.lock().garble_wire();
    let state = session.refresh().await.unwrap();
    assert_eq!(state.cores[0].run, RunState::Halted);
    assert_eq!(state.cores[0].pc, Some(0x0800_0400));
    session.read_memory(0x2000_0000, 4).await.unwrap();
    assert!(events.try_recv().is_err());
    assert_eq!(sim.sim.lock().resets, 0);
}

#[tokio::test]
async fn another_chip_does_not_take_the_place_of_the_one_that_lost_power() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    let mut events = session.subscribe();
    {
        let mut sim = sim.sim.lock();
        sim.power_off();
        sim.set_dpidr(0x0BB1_1477);
        sim.power_on();
    }
    let lost = tokio::time::timeout(WAIT, events.recv()).await;
    match lost.unwrap().unwrap().kind {
        EventKind::ContactLost { message } => {
            assert!(message.contains("open a new one"), "{message}")
        }
        other => panic!("unexpected event {other:?}"),
    }
    assert_eq!(session.state().cores[0].run, RunState::Unreachable);
}

#[tokio::test]
async fn closing_lets_the_target_run_without_a_debugger() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    session.set_breakpoint(CORE, 0x0800_0400).await.unwrap();
    session.halt(CORE).await.unwrap();
    session.close_and_wait(WAIT).await.unwrap();

    let mut sim = sim.sim.lock();
    assert!(!sim.is_halted(), "the halted core is let run");
    assert_eq!(sim.bus_read(0xE000_EDF0) & 1, 0, "C_DEBUGEN is off");
    assert_eq!(sim.bus_read(0xE000_EDFC) & 0xFF1, 0, "no vector catch");
    assert_eq!(
        sim.bus_read(0xE000_2008),
        0,
        "breakpoint comparator cleared"
    );
    assert!(!sim.debug_power_requested());
    // A fault now runs the firmware's own handler instead of freezing the board.
    sim.raise_fault(3, 0x0800_0300, 0, 1 << 30);
    assert!(!sim.is_halted());
}

#[tokio::test]
async fn closing_at_a_bkpt_lets_the_core_run_past_it() {
    // Run again without a debugger, the instruction would raise a HardFault. A semihosting
    // call is moved past as failed, and any other instruction is still to be run.
    for (instruction, r0_after, pc_after) in [
        (0xBF00_BE00, 0x01, 0x602),
        (0xBF00_BEAB, u32::MAX, 0x602),
        (0xBF00_BF00, 0x01, 0x600),
    ] {
        let engine = engine();
        let (sim, session) = open(&engine).await;
        {
            let mut sim = sim.sim.lock();
            sim.poke(0x600, instruction);
            sim.set_core_register(0, 0x01);
            sim.execute_bkpt(0x600);
        }
        session.wait_for_halt(CORE, WAIT).await.unwrap();
        session.close_and_wait(WAIT).await.unwrap();
        let mut sim = sim.sim.lock();
        assert!(!sim.is_halted());
        assert_eq!(sim.bus_read(0xE000_EDF0) & 1, 0, "C_DEBUGEN is off");
        assert_eq!(sim.core_register(15), pc_after);
        assert_eq!(sim.core_register(0), r0_after);
    }

    // At a software breakpoint the instruction it replaced is back, and still to be run.
    let engine = engine();
    let (sim, session) = open(&engine).await;
    sim.sim.lock().poke(0x2000_0200, 0x4770_BF00);
    session.set_breakpoint(CORE, 0x2000_0200).await.unwrap();
    assert!(sim.sim.lock().execute_to(0x2000_0200));
    session.wait_for_halt(CORE, WAIT).await.unwrap();
    session.close_and_wait(WAIT).await.unwrap();
    let sim = sim.sim.lock();
    assert!(!sim.is_halted());
    assert_eq!(sim.peek(0x2000_0200), 0x4770_BF00);
    assert_eq!(sim.core_register(15), 0x2000_0200);
}

#[tokio::test]
async fn closing_without_a_runtime_returns_after_the_detach() {
    let engine = engine();
    let (sim, session) = open(&engine).await;
    session.halt(CORE).await.unwrap();
    // The session's worker is its own thread, so blocking this one is fine.
    session.close_blocking(WAIT).unwrap();

    // Everything a detach does is already done, so a program may exit now.
    {
        let mut sim = sim.sim.lock();
        assert!(!sim.is_halted());
        assert_eq!(sim.bus_read(0xE000_EDF0) & 1, 0, "C_DEBUGEN is off");
        assert!(!sim.debug_power_requested());
    }
    assert!(
        engine
            .open(&session.probe().id, Default::default())
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn closing_can_leave_halted_cores_halted() {
    let engine = engine();
    let sim = engine.add_simulator(SimTarget::free_running());
    let options = SessionOptions {
        halt: true,
        leave_halted: true,
        ..Default::default()
    };
    let session = engine.open(&sim.id, options).await.unwrap();
    session.close_and_wait(WAIT).await.unwrap();

    {
        let mut sim = sim.sim.lock();
        assert!(sim.is_halted());
        assert_eq!(sim.bus_read(0xE000_EDF0) & 1, 1, "C_DEBUGEN stays on");
        assert_eq!(sim.bus_read(0xE000_EDFC) & 0xFF1, 0, "no vector catch");
    }

    // The choice can also be made just before closing.
    let session = engine
        .open(&sim.id, SessionOptions::default())
        .await
        .unwrap();
    session.halt(CORE).await.unwrap();
    session.leave_halted_on_close(true).await.unwrap();
    session.close_and_wait(WAIT).await.unwrap();
    assert!(sim.sim.lock().is_halted());
}

#[tokio::test]
async fn connecting_under_reset_halts_on_the_first_instruction() {
    let engine = engine();
    let mut target = SimTarget::free_running();
    target.poke(0x0, 0x2000_8000);
    target.poke(0x4, 0x0800_0101);
    let sim = engine.add_simulator(target);
    let options = SessionOptions {
        connect_under_reset: true,
        halt: true,
        ..Default::default()
    };
    let session = engine.open(&sim.id, options).await.unwrap();
    let state = &session.state().cores[0];
    assert_eq!(state.run, RunState::Halted);
    assert_eq!(state.halt_reason, Some(HaltReason::ResetCatch));
    assert_eq!(state.pc, Some(0x0800_0100));
    session.close_and_wait(WAIT).await.unwrap();

    // Without a halt request the firmware is let run once the session is set up.
    let options = SessionOptions {
        connect_under_reset: true,
        ..Default::default()
    };
    let session = engine.open(&sim.id, options).await.unwrap();
    assert_eq!(session.state().cores[0].run, RunState::Running);
    assert!(!sim.sim.lock().is_halted());
}
