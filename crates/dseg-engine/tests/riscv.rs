//! RISC-V sessions through the engine, against the simulated Debug Module behind a JTAG
//! DTM.

use std::time::Duration;

use dseg_engine::sim::riscv::{SimDebugModule, SimHart};
use dseg_engine::{
    CoreId, Engine, EngineConfig, Error, EventKind, HaltReason, Register, ResetKind,
    RiscvSimulator, RunState, Session, SessionOptions, WatchKind, is_riscv,
};

const HART: CoreId = CoreId(0);
const WAIT: Duration = Duration::from_secs(5);
/// Where the simulated module's RAM starts, and where its harts start running.
const RAM: u64 = 0x8000_0000;
/// The `dcsr` CSR.
const DCSR: u16 = 0x7B0;
/// `dcsr.ebreakm`, `ebreaks` and `ebreaku`: `ebreak` halts the hart in every mode.
const EBREAK_HALTS: u64 = (1 << 15) | (1 << 13) | (1 << 12);

fn engine() -> Engine {
    Engine::new(EngineConfig {
        usb: false,
        poll_interval: Duration::from_millis(2),
        ..Default::default()
    })
}

async fn open(engine: &Engine, module: SimDebugModule) -> (RiscvSimulator, Session) {
    let sim = engine.add_riscv_simulator(module);
    let session = engine
        .open(&sim.id, SessionOptions::default())
        .await
        .unwrap();
    (sim, session)
}

fn one_hart() -> SimDebugModule {
    SimDebugModule::new(vec![SimHart::rv32()])
}

fn reg(name: &str) -> Register {
    name.parse().unwrap()
}

/// Whether trigger `slot` of hart `index` is set to anything.
fn trigger_set(sim: &RiscvSimulator, index: usize, slot: usize) -> bool {
    let (tdata1, _) = sim.module.lock().unwrap().hart(index).trigger(slot);
    // A disabled mcontrol trigger has no action mode bits (M, S, U) and no access bits.
    tdata1 & 0x5F != 0
}

#[tokio::test]
async fn a_riscv_simulator_opens_as_a_riscv_target() {
    let engine = engine();
    let (sim, session) = open(&engine, one_hart()).await;

    let target = session.target();
    assert_eq!(target.chip, "Simulated RISC-V");
    assert_eq!(target.family.as_deref(), Some("riscv"));
    assert_eq!(target.dpidr, 0x1000_0001);
    assert_eq!(target.cores.len(), 1);
    let core = &target.cores[0];
    assert_eq!(core.name, "hart0");
    assert_eq!(core.core_type, "RV32IMAC");
    assert_eq!(core.arch, "rv32");
    assert!(!core.has_fpu);
    assert_eq!((core.breakpoints, core.watchpoints), (4, 4));
    assert_eq!(core.registers.len(), 33);
    assert!(core.registers.contains(&reg("a0")));
    assert!(core.registers.contains(&reg("pc")));
    assert_eq!(target.memory[0].start, RAM);

    // The hart was running and still is; ebreak now halts it.
    let state = session.state();
    assert!(state.attached);
    assert_eq!(state.cores[0].run, RunState::Running);
    let module = sim.module.lock().unwrap();
    assert!(!module.hart(0).halted());
    assert_eq!(module.hart(0).csrs[&DCSR] & EBREAK_HALTS, EBREAK_HALTS);
}

#[tokio::test]
async fn chip_riscv_is_recognised() {
    assert!(is_riscv("riscv"));
    assert!(is_riscv(" RISC-V "));
    assert!(!is_riscv("rp2040"));
}

#[tokio::test]
async fn halt_step_and_resume_track_the_hart() {
    let engine = engine();
    let (sim, session) = open(&engine, one_hart()).await;

    let halted = session.halt(HART).await.unwrap();
    assert_eq!(halted.run, RunState::Halted);
    assert_eq!(halted.halt_reason, Some(HaltReason::Request));
    assert_eq!(halted.pc, Some(RAM));
    assert!(sim.module.lock().unwrap().hart(0).halted());

    // The simulated hart advances four bytes a step.
    let stepped = session.step(HART).await.unwrap();
    assert_eq!(stepped.halt_reason, Some(HaltReason::Step));
    assert_eq!(stepped.pc, Some(RAM + 4));

    let resumed = session.resume(HART).await.unwrap();
    assert_eq!(resumed.run, RunState::Running);
    assert!(!sim.module.lock().unwrap().hart(0).halted());

    // A halt the session did not ask for is noticed by polling.
    sim.module.lock().unwrap().hit(0, RAM + 0x40, 3);
    let state = session.wait_for_halt(HART, WAIT).await.unwrap();
    assert_eq!(state.pc, Some(RAM + 0x40));
    assert_eq!(state.halt_reason, Some(HaltReason::Request));
}

#[tokio::test]
async fn registers_are_read_and_written_by_name() {
    let engine = engine();
    let (sim, session) = open(&engine, one_hart()).await;

    let err = session.read_registers(HART, vec![reg("a0")]).await;
    assert!(matches!(err, Err(Error::NotHalted(HART))), "{err:?}");

    session.halt(HART).await.unwrap();
    session
        .write_register(HART, reg("a0"), 0x1234)
        .await
        .unwrap();
    session
        .write_register(HART, reg("x2"), 0x8000_8000)
        .await
        .unwrap();
    assert_eq!(sim.module.lock().unwrap().hart(0).gprs[10], 0x1234);

    let values = session
        .read_registers(HART, vec![reg("a0"), Register::SP, Register::PC])
        .await
        .unwrap();
    let values: Vec<(String, u64)> = values
        .iter()
        .map(|v| (v.register.to_string(), v.value))
        .collect();
    assert_eq!(
        values,
        [
            ("a0".into(), 0x1234),
            ("sp".into(), 0x8000_8000),
            ("pc".into(), RAM)
        ]
    );

    // Writing the PC moves where the hart resumes.
    session
        .write_register(HART, Register::PC, RAM + 0x100)
        .await
        .unwrap();
    assert_eq!(session.state().cores[0].pc, Some(RAM + 0x100));

    let all = session.read_all_registers(HART).await.unwrap();
    assert_eq!(all.len(), 33);

    // CSRs are reachable by name too.
    let mstatus = session
        .read_registers(HART, vec![reg("mstatus")])
        .await
        .unwrap();
    assert_eq!(mstatus[0].value, 0);

    let err = session.read_registers(HART, vec![reg("xpsr")]).await;
    assert!(matches!(err, Err(Error::InvalidArgument(_))), "{err:?}");
    let err = session.write_register(HART, reg("a1"), 1 << 32).await;
    assert!(matches!(err, Err(Error::InvalidArgument(_))), "{err:?}");
}

#[tokio::test]
async fn an_rv64_hart_has_64_bit_registers() {
    let engine = engine();
    let (_sim, session) = open(&engine, SimDebugModule::new(vec![SimHart::rv64()])).await;
    let core = &session.target().cores[0];
    assert_eq!(core.core_type, "RV64IMAC");
    assert_eq!(core.arch, "rv64");

    session.halt(HART).await.unwrap();
    let value = 0x0123_4567_89AB_CDEF;
    session
        .write_register(HART, reg("t0"), value)
        .await
        .unwrap();
    let read = session.read_registers(HART, vec![reg("t0")]).await.unwrap();
    assert_eq!(read[0].value, value);
}

#[tokio::test]
async fn memory_is_reached_through_the_system_bus_while_running() {
    let engine = engine();
    let (sim, session) = open(&engine, one_hart()).await;

    let data: Vec<u8> = (0..300).map(|i| i as u8).collect();
    session
        .write_memory(RAM + 0x101, data.clone())
        .await
        .unwrap();
    assert_eq!(session.read_memory(RAM + 0x101, 300).await.unwrap(), data);
    assert_eq!(
        sim.module
            .lock()
            .unwrap()
            .read_memory(RAM + 0x101, 300)
            .unwrap(),
        data
    );

    session
        .write_words(RAM + 0x800, vec![0xDEAD_BEEF, 0x0BAD_F00D])
        .await
        .unwrap();
    assert_eq!(
        session.read_words(RAM + 0x800, 2).await.unwrap(),
        [0xDEAD_BEEF, 0x0BAD_F00D]
    );
    let ranges = session
        .read_memory_ranges(vec![(RAM + 0x800, 4), (RAM + 0x101, 2)])
        .await
        .unwrap();
    assert_eq!(ranges, [vec![0xEF, 0xBE, 0xAD, 0xDE], vec![0, 1]]);

    let err = session.read_memory(0x4000_0000, 4).await;
    assert!(
        matches!(
            err,
            Err(Error::MemoryFault {
                address: 0x4000_0000,
                len: 4
            })
        ),
        "{err:?}"
    );
    assert_eq!(session.state().cores[0].run, RunState::Running);
}

#[tokio::test]
async fn without_a_system_bus_memory_needs_a_halted_hart() {
    let engine = engine();
    let (_sim, session) = open(&engine, one_hart().without_system_bus()).await;

    let err = session.read_memory(RAM, 4).await;
    assert!(matches!(err, Err(Error::NotHalted(HART))), "{err:?}");

    session.halt(HART).await.unwrap();
    session
        .write_memory(RAM + 0x10, vec![1, 2, 3, 4, 5, 6])
        .await
        .unwrap();
    assert_eq!(
        session.read_memory(RAM + 0x10, 6).await.unwrap(),
        [1, 2, 3, 4, 5, 6]
    );
    let err = session.read_memory(0x4000_0000, 4).await;
    assert!(matches!(err, Err(Error::MemoryFault { .. })), "{err:?}");
}

#[tokio::test]
async fn breakpoints_use_triggers() {
    let engine = engine();
    let (sim, session) = open(&engine, one_hart()).await;
    let at = RAM + 0x200;

    // Setting one on a running hart halts it only for the moment that takes.
    let bp = session.set_breakpoint(HART, at).await.unwrap();
    assert_eq!(bp.address, at);
    assert_eq!(bp.comparator, Some(0));
    assert_eq!(session.state().cores[0].run, RunState::Running);
    assert!(!sim.module.lock().unwrap().hart(0).halted());
    assert_eq!(sim.module.lock().unwrap().hart(0).trigger(0).1, at);
    assert_eq!(session.breakpoints(HART).await.unwrap(), [bp]);
    // The same address again reuses the trigger.
    session.set_breakpoint(HART, at).await.unwrap();
    assert_eq!(session.breakpoints(HART).await.unwrap().len(), 1);

    sim.module.lock().unwrap().hit(0, at, 2);
    let state = session.wait_for_halt(HART, WAIT).await.unwrap();
    assert_eq!(
        state.halt_reason,
        Some(HaltReason::Breakpoint { address: at })
    );
    assert_eq!(state.pc, Some(at));

    // Resuming steps past the breakpoint with its trigger off, then sets it again.
    session.resume(HART).await.unwrap();
    {
        let module = sim.module.lock().unwrap();
        assert!(!module.hart(0).halted());
        assert_eq!(module.hart(0).pc, at + 4);
    }
    assert!(trigger_set(&sim, 0, 0));

    assert!(session.clear_breakpoint(HART, at).await.unwrap());
    assert!(!session.clear_breakpoint(HART, at).await.unwrap());
    assert!(!trigger_set(&sim, 0, 0));

    let err = session.set_breakpoint(HART, RAM + 1).await;
    assert!(matches!(err, Err(Error::InvalidArgument(_))), "{err:?}");
}

#[tokio::test]
async fn running_out_of_triggers_says_so() {
    let engine = engine();
    let (_sim, session) = open(&engine, one_hart()).await;
    for i in 0..3 {
        session.set_breakpoint(HART, RAM + 4 * i).await.unwrap();
    }
    session
        .set_watchpoint(HART, RAM + 0x100, 4, WatchKind::Write)
        .await
        .unwrap();
    // Breakpoints and watchpoints share the four triggers.
    let err = session.set_breakpoint(HART, RAM + 0x40).await;
    assert!(
        matches!(err, Err(Error::NoFreeComparator { total: 4, .. })),
        "{err:?}"
    );
    let err = session
        .set_watchpoint(HART, RAM + 0x200, 4, WatchKind::Read)
        .await;
    assert!(
        matches!(err, Err(Error::NoFreeComparator { total: 4, .. })),
        "{err:?}"
    );
}

#[tokio::test]
async fn watchpoints_use_triggers_and_report_their_address() {
    let engine = engine();
    let (sim, session) = open(&engine, one_hart()).await;
    let watched = RAM + 0x1000;

    let wp = session
        .set_watchpoint(HART, watched, 8, WatchKind::ReadWrite)
        .await
        .unwrap();
    assert_eq!(
        (wp.address, wp.len, wp.kind),
        (watched, 8, WatchKind::ReadWrite)
    );
    assert_eq!(session.watchpoints(HART).await.unwrap(), [wp]);
    // An eight-byte range is a NAPOT match on the trigger.
    assert_eq!(
        sim.module.lock().unwrap().hart(0).trigger(0).1,
        watched | 0b11
    );

    sim.module.lock().unwrap().hit(0, RAM + 0x24, 2);
    let state = session.wait_for_halt(HART, WAIT).await.unwrap();
    assert_eq!(
        state.halt_reason,
        Some(HaltReason::Watchpoint {
            address: Some(watched)
        })
    );

    // Resuming steps the access with the watchpoint off, then sets it again.
    session.resume(HART).await.unwrap();
    assert!(trigger_set(&sim, 0, 0));
    assert!(session.clear_watchpoint(HART, watched).await.unwrap());
    assert!(!trigger_set(&sim, 0, 0));

    let err = session
        .set_watchpoint(HART, watched + 2, 4, WatchKind::Write)
        .await;
    assert!(matches!(err, Err(Error::InvalidArgument(_))), "{err:?}");
    let err = session
        .set_watchpoint(HART, watched, 3, WatchKind::Write)
        .await;
    assert!(matches!(err, Err(Error::InvalidArgument(_))), "{err:?}");
}

#[tokio::test]
async fn an_ebreak_in_the_firmware_is_stepped_over() {
    let engine = engine();
    let (sim, session) = open(&engine, one_hart()).await;
    // c.ebreak, as a compiled __builtin_trap() or a hard-coded breakpoint.
    session
        .write_memory(RAM + 0x300, vec![0x02, 0x90])
        .await
        .unwrap();
    sim.module.lock().unwrap().hit(0, RAM + 0x300, 1);
    let state = session.wait_for_halt(HART, WAIT).await.unwrap();
    assert_eq!(
        state.halt_reason,
        Some(HaltReason::Breakpoint {
            address: RAM + 0x300
        })
    );
    session.resume(HART).await.unwrap();
    assert_eq!(sim.module.lock().unwrap().hart(0).pc, RAM + 0x302);
}

#[tokio::test]
async fn reset_with_halt_stops_at_the_reset_vector_with_triggers_kept() {
    let engine = engine();
    let hart = SimHart::rv32().with_reset_vector(RAM + 0x80);
    let (sim, session) = open(&engine, SimDebugModule::new(vec![hart])).await;
    session.set_breakpoint(HART, RAM + 0x400).await.unwrap();
    session.halt(HART).await.unwrap();
    session
        .write_register(HART, Register::PC, RAM + 0x600)
        .await
        .unwrap();

    let report = session.reset(ResetKind::Halt).await.unwrap();
    let core = &report.cores[0];
    assert_eq!(core.run, RunState::Halted);
    assert_eq!(core.halt_reason, Some(HaltReason::ResetCatch));
    assert_eq!(core.pc, Some(RAM + 0x80));
    // The reset cleared the trigger and dcsr; the session set them again.
    assert!(trigger_set(&sim, 0, 0));
    let dcsr = sim.module.lock().unwrap().hart(0).csrs[&DCSR];
    assert_eq!(dcsr & EBREAK_HALTS, EBREAK_HALTS);

    let report = session.reset(ResetKind::Run).await.unwrap();
    assert_eq!(report.cores[0].run, RunState::Running);
    assert!(!sim.module.lock().unwrap().hart(0).halted());
    assert!(trigger_set(&sim, 0, 0));
}

#[tokio::test]
async fn a_held_reset_lasts_until_the_next_reset_or_resume() {
    let engine = engine();
    let harts = SimDebugModule::new(vec![SimHart::rv32(); 2]);
    let (sim, session) = open(&engine, harts).await;
    session.set_breakpoint(HART, RAM + 0x400).await.unwrap();
    let state = session.reset(ResetKind::Hold).await.unwrap();
    assert!(state.cores.iter().all(|c| c.run == RunState::InReset));
    assert!(sim.module.lock().unwrap().reset_line());
    let state = session.refresh().await.unwrap();
    assert_eq!(state.cores[0].run, RunState::InReset);
    assert!(session.halt(HART).await.is_err());

    let state = session.resume(HART).await.unwrap();
    assert_eq!(state.run, RunState::Running);
    assert_eq!(session.state().cores[1].run, RunState::Running);
    assert!(!sim.module.lock().unwrap().reset_line());
    assert!(trigger_set(&sim, 0, 0));
}

#[tokio::test]
async fn breakpoints_survive_a_reset_the_session_did_not_ask_for() {
    let engine = engine();
    let (sim, session) = open(&engine, one_hart()).await;
    session.set_breakpoint(HART, RAM + 0x400).await.unwrap();
    session
        .set_watchpoint(HART, RAM + 0x100, 4, WatchKind::Write)
        .await
        .unwrap();

    // Once while the hart runs, and once while it is halted.
    for halted in [false, true] {
        if halted {
            session.halt(HART).await.unwrap();
        }
        let mut events = session.subscribe();
        sim.module.lock().unwrap().reset_harts();
        assert!(!trigger_set(&sim, 0, 0), "the reset clears the triggers");
        let state = session.refresh().await.unwrap();
        assert_eq!(state.cores[0].run, RunState::Running);
        assert_eq!(state.cores[0].pc, None);
        assert!(trigger_set(&sim, 0, 0));
        assert!(trigger_set(&sim, 0, 1));
        let dcsr = sim.module.lock().unwrap().hart(0).csrs[&DCSR];
        assert_eq!(dcsr & EBREAK_HALTS, EBREAK_HALTS);
        assert!(!sim.module.lock().unwrap().hart(0).halted());

        // Clients see one reset. Halting the hart to set its triggers does not show.
        let mut resets = 0;
        while let Ok(event) = events.try_recv() {
            match event.kind {
                EventKind::Reset { kind: None } => resets += 1,
                EventKind::Resumed { .. } if halted => {}
                other => panic!("unexpected event {other:?}"),
            }
        }
        assert_eq!(resets, 1);
    }

    // The breakpoint that was set again halts the hart.
    sim.module.lock().unwrap().hit(0, RAM + 0x400, 2);
    let state = session.wait_for_halt(HART, WAIT).await.unwrap();
    assert_eq!(
        state.halt_reason,
        Some(HaltReason::Breakpoint {
            address: RAM + 0x400
        })
    );
}

#[tokio::test]
async fn a_hart_without_power_does_not_stop_a_session() {
    let engine = engine();
    let hart1 = CoreId(1);
    let mut module = SimDebugModule::new(vec![SimHart::rv32(), SimHart::rv32()]);
    module.power_down(1);
    let (sim, session) = open(&engine, module).await;
    let state = session.state();
    assert_eq!(state.cores[0].run, RunState::Running);
    assert_eq!(state.cores[1].run, RunState::Unknown);
    // The other hart says what this one is likely to be.
    let cores = &session.target().cores;
    assert_eq!(cores[1].core_type, "RISC-V");
    assert_eq!(cores[1].arch, "rv32");
    assert_eq!(cores[1].registers.len(), 33);

    session.halt(HART).await.unwrap();
    for err in [
        session.halt(hart1).await.unwrap_err(),
        session.set_breakpoint(hart1, RAM + 0x20).await.unwrap_err(),
    ] {
        assert!(matches!(err, Error::NoTarget(_)), "{err:?}");
        assert!(err.to_string().contains("hart1"), "{err}");
    }

    // With power it becomes a core like any other.
    sim.module.lock().unwrap().power_up(1);
    let state = session.refresh().await.unwrap();
    assert_eq!(state.cores[0].run, RunState::Halted);
    assert_eq!(state.cores[1].run, RunState::Running);
    let dcsr = sim.module.lock().unwrap().hart(1).csrs[&DCSR];
    assert_eq!(dcsr & EBREAK_HALTS, EBREAK_HALTS);
    session.set_breakpoint(hart1, RAM + 0x20).await.unwrap();
    assert!(trigger_set(&sim, 1, 0));

    // Its breakpoints come back with it.
    sim.module.lock().unwrap().power_down(1);
    let state = session.refresh().await.unwrap();
    assert_eq!(state.cores[1].run, RunState::Unknown);
    sim.module.lock().unwrap().power_up(1);
    assert!(!trigger_set(&sim, 1, 0));
    session.refresh().await.unwrap();
    assert!(trigger_set(&sim, 1, 0));

    // One cleared while the hart is off stays off.
    sim.module.lock().unwrap().power_down(1);
    session.refresh().await.unwrap();
    assert!(session.clear_breakpoint(hart1, RAM + 0x20).await.unwrap());
    sim.module.lock().unwrap().power_up(1);
    session.refresh().await.unwrap();
    assert!(!trigger_set(&sim, 1, 0));
}

#[tokio::test]
async fn the_first_hart_may_be_the_one_without_power() {
    let engine = engine();
    let hart1 = CoreId(1);
    let mut module = SimDebugModule::new(vec![SimHart::rv32(), SimHart::rv32()]);
    module.power_down(0);
    let (sim, session) = open(&engine, module).await;
    assert_eq!(session.state().cores[0].run, RunState::Unknown);
    session.set_breakpoint(hart1, RAM + 0x20).await.unwrap();

    let report = session.reset(ResetKind::Halt).await.unwrap();
    assert_eq!(report.cores[0].run, RunState::Unknown);
    assert_eq!(report.cores[1].run, RunState::Halted);
    assert!(trigger_set(&sim, 1, 0));
}

#[tokio::test]
async fn a_target_with_no_hart_available_does_not_open() {
    let engine = engine();
    let mut module = one_hart();
    module.power_down(0);
    let sim = engine.add_riscv_simulator(module);
    let err = engine.open(&sim.id, SessionOptions::default()).await;
    assert!(matches!(err, Err(Error::NoTarget(_))), "{err:?}");
}

#[tokio::test]
async fn each_hart_is_a_core() {
    let engine = engine();
    let module = SimDebugModule::new(vec![SimHart::rv32(), SimHart::rv32().with_triggers(2)]);
    let (sim, session) = open(&engine, module).await;
    let cores = &session.target().cores;
    assert_eq!(cores.len(), 2);
    assert_eq!(cores[1].name, "hart1");
    assert_eq!(cores[1].breakpoints, 2);

    let hart1 = CoreId(1);
    session.halt(hart1).await.unwrap();
    session.write_register(hart1, reg("a0"), 7).await.unwrap();
    {
        let module = sim.module.lock().unwrap();
        assert!(!module.hart(0).halted());
        assert!(module.hart(1).halted());
        assert_eq!(module.hart(1).gprs[10], 7);
        assert_eq!(module.hart(0).gprs[10], 0);
    }
    let state = session.state();
    assert_eq!(state.cores[0].run, RunState::Running);
    assert_eq!(state.cores[1].run, RunState::Halted);

    session.set_breakpoint(hart1, RAM + 0x20).await.unwrap();
    assert!(trigger_set(&sim, 1, 0));
    assert!(!trigger_set(&sim, 0, 0));

    let err = session.halt(CoreId(2)).await;
    assert!(matches!(err, Err(Error::CoreNotFound(_))), "{err:?}");
}

/// The next event, which must come soon.
async fn next_event(
    events: &mut tokio::sync::broadcast::Receiver<dseg_engine::Event>,
) -> EventKind {
    let event = tokio::time::timeout(WAIT, events.recv()).await;
    event.expect("an event").unwrap().kind
}

#[tokio::test]
async fn a_session_goes_on_when_the_chip_gets_its_power_back() {
    // Without power, TDO reads high where the board pulls it up, and low otherwise.
    for (tdo, halted) in [(true, false), (false, true)] {
        let engine = engine();
        let (sim, session) = open(&engine, one_hart()).await;
        session.set_breakpoint(HART, RAM + 0x400).await.unwrap();
        if halted {
            session.halt(HART).await.unwrap();
        }
        let mut events = session.subscribe();

        sim.module.lock().unwrap().power_off_chip(tdo);
        let lost = next_event(&mut events).await;
        assert!(matches!(lost, EventKind::ContactLost { .. }), "{lost:?}");
        let state = session.state();
        assert!(state.attached, "the probe is still there");
        assert_eq!(state.cores[0].run, RunState::Unreachable);
        for result in [
            session.halt(HART).await.map(drop),
            session.step(HART).await.map(drop),
            session
                .read_registers(HART, vec![reg("pc")])
                .await
                .map(drop),
        ] {
            assert!(matches!(result, Err(Error::NoTarget(_))), "{result:?}");
        }

        sim.module.lock().unwrap().power_on_chip();
        let restored = next_event(&mut events).await;
        assert!(
            matches!(restored, EventKind::ContactRestored),
            "{restored:?}"
        );
        let reset = next_event(&mut events).await;
        assert!(
            matches!(reset, EventKind::Reset { kind: None }),
            "{reset:?}"
        );
        assert_eq!(session.state().cores[0].run, RunState::Running);

        // The breakpoint and halting on ebreak are set again.
        assert!(trigger_set(&sim, 0, 0));
        let dcsr = sim.module.lock().unwrap().hart(0).csrs[&DCSR];
        assert_eq!(dcsr & EBREAK_HALTS, EBREAK_HALTS);
        sim.module.lock().unwrap().hit(0, RAM + 0x400, 2);
        let state = session.wait_for_halt(HART, WAIT).await.unwrap();
        assert_eq!(state.pc, Some(RAM + 0x400));
        session
            .write_memory(RAM + 0x100, vec![1, 2, 3, 4])
            .await
            .unwrap();
        assert_eq!(
            session.read_memory(RAM + 0x100, 4).await.unwrap(),
            [1, 2, 3, 4]
        );
    }
}

#[tokio::test]
async fn a_short_loss_of_power_shows_as_a_reset() {
    let engine = engine();
    let (sim, session) = open(&engine, one_hart()).await;
    session.set_breakpoint(HART, RAM + 0x400).await.unwrap();
    session.halt(HART).await.unwrap();
    let mut events = session.subscribe();
    {
        let mut module = sim.module.lock().unwrap();
        module.power_off_chip(true);
        module.power_on_chip();
    }
    // The chain is not touched while the chip has no power here, so the TAP keeps its
    // state, and only the module shows that the power was gone.
    let state = session.refresh().await.unwrap();
    assert_eq!(state.cores[0].run, RunState::Running);
    assert!(trigger_set(&sim, 0, 0));
    let seen: Vec<EventKind> = std::iter::from_fn(|| events.try_recv().ok())
        .map(|e| e.kind)
        .collect();
    assert!(
        matches!(
            seen[..],
            [EventKind::Reset { kind: None }, EventKind::Resumed { .. }]
        ),
        "{seen:?}"
    );
}

#[tokio::test]
async fn closing_clears_triggers_and_lets_the_harts_run() {
    let engine = engine();
    let (sim, session) = open(&engine, one_hart()).await;
    session.set_breakpoint(HART, RAM + 0x200).await.unwrap();
    session
        .set_watchpoint(HART, RAM + 0x100, 4, WatchKind::Write)
        .await
        .unwrap();
    session.halt(HART).await.unwrap();
    session.close_and_wait(WAIT).await.unwrap();

    let module = sim.module.lock().unwrap();
    assert!(!module.hart(0).halted());
    assert_eq!(module.hart(0).csrs[&DCSR] & EBREAK_HALTS, 0);
    drop(module);
    assert!(!trigger_set(&sim, 0, 0));
    assert!(!trigger_set(&sim, 0, 1));
}

#[tokio::test]
async fn closing_at_an_ebreak_lets_the_hart_run_past_it() {
    // c.ebreak; ebreak; the ebreak of a semihosting call; and nop, which is still to be run.
    let nop = 0x0000_0013u32;
    for (code, pc_after, a0_after) in [
        ([nop, 0x9002_9002, nop], 0x302, 5),
        ([nop, 0x0010_0073, nop], 0x304, 5),
        (
            [0x01F0_1013, 0x0010_0073, 0x4070_5013],
            0x304,
            u64::from(u32::MAX),
        ),
        ([nop, nop, nop], 0x300, 5),
    ] {
        for module in [one_hart(), one_hart().without_system_bus()] {
            let engine = engine();
            let (sim, session) = open(&engine, module).await;
            {
                let mut module = sim.module.lock().unwrap();
                let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
                assert!(module.write_memory(RAM + 0x2FC, &bytes));
                module.hart_mut(0).gprs[10] = 5;
                module.hit(0, RAM + 0x300, 1);
            }
            session.wait_for_halt(HART, WAIT).await.unwrap();
            session.close_and_wait(WAIT).await.unwrap();
            let module = sim.module.lock().unwrap();
            assert!(!module.hart(0).halted());
            assert_eq!(module.hart(0).csrs[&DCSR] & EBREAK_HALTS, 0);
            assert_eq!(module.hart(0).pc, RAM + pc_after);
            assert_eq!(module.hart(0).gprs[10], a0_after);
        }
    }
}

#[tokio::test]
async fn a_riscv_session_says_what_it_cannot_do() {
    let engine = engine();
    let (_sim, session) = open(&engine, one_hart()).await;
    session.halt(HART).await.unwrap();
    let err = session.diagnose_fault(HART).await;
    assert!(matches!(err, Err(Error::Unsupported(_))), "{err:?}");
}
