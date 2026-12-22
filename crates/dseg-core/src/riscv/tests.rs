use std::sync::Arc;

use dseg_proto::Wire;

use super::dmi::{JtagDtm, MemoryDmi};
use super::*;
use crate::Probe;
use crate::cmsis_dap::CmsisDap;
use crate::cmsis_dap::sim::DapSim;
use crate::jtag::{IdCode, JtagChain};
use crate::sim::jtag::{BasicTap, SimChain, SimTap};
use crate::sim::riscv::{SharedModule, SimDebugModule, SimDtm, SimHart};

/// IDCODE of the GD32VF103's RISC-V DTM.
const GD32VF_DTM: u32 = 0x1000_563D;
/// IDCODE of the GD32VF103's boundary-scan TAP.
const GD32VF_BSC: u32 = 0x7900_07A3;
/// IDCODE of an Arm JTAG-DP.
const ARM_JTAG_DP: u32 = 0x4BA0_0477;
/// Start of the simulated RAM.
const RAM: u64 = 0x8000_0000;

fn tap(t: impl SimTap + 'static) -> Box<dyn SimTap> {
    Box::new(t)
}

fn direct(module: SimDebugModule) -> DebugModule<SimDebugModule> {
    DebugModule::attach(module).unwrap()
}

/// A Debug Module behind a DTM at the TDO end of a GD32VF103-like chain.
fn over_jtag(dtm: SimDtm) -> (DebugModule<JtagDtm<SimChain>>, SharedModule) {
    let module = dtm.module();
    let mut chain = JtagChain::new(SimChain::new(vec![
        tap(dtm),
        tap(BasicTap::new(5, GD32VF_BSC)),
    ]));
    chain.probe().connect(Wire::Jtag).unwrap();
    let scan = chain.scan_chain().unwrap();
    let dtm = JtagDtm::find(chain, &scan).unwrap();
    (DebugModule::attach(dtm).unwrap(), module)
}

fn rv32() -> SimDebugModule {
    SimDebugModule::new(vec![SimHart::rv32()])
}

#[test]
fn the_dtm_is_found_and_identified() {
    let dtm = SimDtm::new(rv32(), GD32VF_DTM);
    let mut chain = JtagChain::new(SimChain::new(vec![
        tap(dtm),
        tap(BasicTap::new(5, GD32VF_BSC)),
    ]));
    chain.probe().connect(Wire::Jtag).unwrap();
    let scan = chain.scan_chain().unwrap();
    let mut dtm = JtagDtm::find(chain, &scan).unwrap();
    assert_eq!(dtm.position().dr_before, 0);
    assert_eq!(dtm.abits(), 7);
    assert_eq!(dtm.idcode().unwrap(), IdCode(GD32VF_DTM));
    assert_eq!(dtm.dtmcs().unwrap().version(), 1);
}

#[test]
fn an_arm_debug_port_ahead_of_the_dtm_is_skipped() {
    let dtm = SimDtm::new(rv32(), GD32VF_DTM).with_abits(10);
    let mut chain = JtagChain::new(SimChain::new(vec![
        tap(BasicTap::new(4, ARM_JTAG_DP).with_idcode_instruction(0xE)),
        tap(dtm),
    ]));
    chain.probe().connect(Wire::Jtag).unwrap();
    let scan = chain.scan_chain().unwrap();
    let mut dtm = JtagDtm::find(chain, &scan).unwrap();
    assert_eq!(dtm.position().dr_before, 1);
    assert_eq!(dtm.abits(), 10);
    // The Arm TAP never saw the DTM's dtmcs instruction.
    assert_eq!(dtm.chain().probe().instruction(0), 0xF);
    let module = DebugModule::attach(dtm).unwrap();
    assert_eq!(module.hart_count(), 1);
}

#[test]
fn a_chain_without_a_dtm_says_so() {
    let mut chain = JtagChain::new(SimChain::new(vec![tap(BasicTap::new(4, ARM_JTAG_DP))]));
    chain.probe().connect(Wire::Jtag).unwrap();
    let scan = chain.scan_chain().unwrap();
    assert!(matches!(
        JtagDtm::find(chain, &scan),
        Err(Error::NoTarget(_))
    ));
}

#[test]
fn a_debug_spec_0_11_dtm_is_refused() {
    let dtm = SimDtm::new(rv32(), GD32VF_DTM).with_version(0);
    let mut chain = JtagChain::new(SimChain::new(vec![tap(dtm)]));
    chain.probe().connect(Wire::Jtag).unwrap();
    let position = chain.scan_chain().unwrap().position(0).unwrap();
    assert!(matches!(
        JtagDtm::new(chain, position),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn dmi_batches_keep_their_order() {
    let (mut module, _) = over_jtag(SimDtm::new(rv32(), GD32VF_DTM));
    let dmi = module.dmi();
    let reads = dmi
        .run(&[
            DmiOp::Write(dm::DATA0, 0x1111_1111),
            DmiOp::Write(dm::DATA0 + 1, 0x2222_2222),
            DmiOp::Write(dm::PROGBUF0, 0x3333_3333),
            DmiOp::Read(dm::DATA0 + 1),
            DmiOp::Read(dm::PROGBUF0),
            DmiOp::Read(dm::DATA0),
        ])
        .unwrap();
    assert_eq!(reads, [0x2222_2222, 0x3333_3333, 0x1111_1111]);
}

#[test]
fn a_busy_dtm_gets_more_idle_cycles() {
    let dtm = SimDtm::new(rv32(), GD32VF_DTM).with_required_idle(9, 1);
    let (mut module, sim) = over_jtag(dtm);
    assert!(module.dmi().idle_cycles() >= 8);
    let ops: Vec<DmiOp> = (0..100)
        .map(|i| DmiOp::Write(dm::PROGBUF0 + (i % 2), i))
        .chain([DmiOp::Read(dm::PROGBUF0), DmiOp::Read(dm::PROGBUF0 + 1)])
        .collect();
    assert_eq!(module.dmi().run(&ops).unwrap(), [98, 99]);
    // Memory still reads back right at the slower pace.
    module.write_u32(RAM, 0xDEAD_BEEF).unwrap();
    assert_eq!(module.read_u32(RAM).unwrap(), 0xDEAD_BEEF);
    assert_eq!(
        sim.lock().unwrap().read_memory(RAM, 4).unwrap(),
        0xDEAD_BEEFu32.to_le_bytes()
    );
}

/// A DTM alone on its chain that needs more idle cycles than it says, so that its first
/// operation is still running when the next scan arrives.
fn impatient_dtm(sim: SharedModule) -> JtagDtm<SimChain> {
    let dtm = SimDtm::with_module(sim, GD32VF_DTM).with_required_idle(9, 1);
    let mut chain = JtagChain::new(SimChain::new(vec![tap(dtm)]));
    chain.probe().connect(Wire::Jtag).unwrap();
    let scan = chain.scan_chain().unwrap();
    JtagDtm::find(chain, &scan).unwrap()
}

#[test]
fn a_busy_dtm_does_not_run_an_operation_twice() {
    let words: Vec<u32> = (1..=100).map(|i| 0x0101_0101 * i).collect();
    let sim: SharedModule = SimDtm::new(rv32(), GD32VF_DTM).module();
    // Every access to sbdata0 also moves on to the next address, so one that reached the
    // module twice would shift all the words after it.
    let prepare = |control: u32| {
        let mut module = sim.lock().unwrap();
        assert!(module.dmi_write(dm::DMCONTROL, dmcontrol::DMACTIVE));
        assert!(module.dmi_write(dm::SBCS, sbcs::access(4) | sbcs::SBAUTOINCREMENT | control));
        assert!(module.dmi_write(dm::SBADDRESS0, RAM as u32));
    };

    prepare(0);
    let mut dtm = impatient_dtm(Arc::clone(&sim));
    let too_few = dtm.idle_cycles();
    let writes: Vec<DmiOp> = words
        .iter()
        .map(|&word| DmiOp::Write(dm::SBDATA0, word))
        .collect();
    assert_eq!(dtm.run(&writes).unwrap(), []);
    assert!(dtm.idle_cycles() > too_few, "the DTM never answered busy");
    let mut expected: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    expected.extend([0; 16]);
    let stored = sim.lock().unwrap().read_memory(RAM, 416).unwrap();
    assert_eq!(stored, expected);

    prepare(sbcs::SBREADONADDR | sbcs::SBREADONDATA);
    let mut dtm = impatient_dtm(Arc::clone(&sim));
    assert_eq!(dtm.run(&[DmiOp::Read(dm::SBDATA0); 100]).unwrap(), words);
}

#[test]
fn a_busy_dtm_still_gives_the_result_of_a_lone_read() {
    let sim: SharedModule = SimDtm::new(rv32(), GD32VF_DTM).module();
    {
        let mut module = sim.lock().unwrap();
        module.dmi_write(dm::DMCONTROL, dmcontrol::DMACTIVE);
        module.dmi_write(dm::PROGBUF0, 0x1234_5678);
    }
    let mut dtm = impatient_dtm(sim);
    assert_eq!(dtm.read(dm::PROGBUF0).unwrap(), 0x1234_5678);
    assert_eq!(dtm.read(dm::PROGBUF0 + 1).unwrap(), 0);
}

#[test]
fn slow_abstract_commands_give_the_same_results() {
    for operations in 0..8 {
        let slow = |module: SimDebugModule| {
            let mut module = direct(module.with_command_time(operations));
            module.halt().unwrap();
            module
        };
        let mut module = slow(rv32());
        module.write_register(Register::Gpr(10), 0x1234).unwrap();
        assert_eq!(module.read_register(Register::Gpr(10)).unwrap(), 0x1234);
        assert_eq!(module.read_register(Register::Pc).unwrap(), RAM);
        // A command that fails still says why.
        let e = module.read_register(Register::Csr(0x123)).unwrap_err();
        assert!(e.to_string().contains("does not exist"), "{e}");
        assert_eq!(module.read_register(Register::Gpr(10)).unwrap(), 0x1234);

        let mut module = slow(SimDebugModule::new(vec![SimHart::rv64()]));
        let wide = 0x1122_3344_5566_7788;
        module.write_register(Register::Gpr(10), wide).unwrap();
        assert_eq!(module.read_register(Register::Gpr(10)).unwrap(), wide);

        // Memory and CSRs through the program buffer.
        let mut module = slow(
            SimDebugModule::new(vec![SimHart::rv32().without_abstract_csr()]).without_system_bus(),
        );
        module.write_u32(RAM + 0x10, 0xDEAD_BEEF).unwrap();
        assert_eq!(module.read_u32(RAM + 0x10).unwrap(), 0xDEAD_BEEF);
        assert!(matches!(
            module.read_u32(0x1000),
            Err(Error::MemoryFault { .. })
        ));
        assert_eq!(module.read_register(Register::Pc).unwrap(), RAM);
        assert_eq!(module.trigger_count().unwrap(), 4);
    }
}

#[test]
fn attach_counts_harts_and_reads_features() {
    let module = direct(SimDebugModule::new(vec![SimHart::rv32(), SimHart::rv32()]));
    assert_eq!(module.hart_count(), 2);
    assert_eq!(module.spec_version(), "1.0");
    assert_eq!(module.progbuf_size(), 2);
    assert_eq!(module.data_count(), 2);
    assert!(module.has_system_bus());
    let old = direct(rv32().with_version(2).without_system_bus());
    assert_eq!(old.spec_version(), "0.13");
    assert!(!old.has_system_bus());
}

#[test]
fn a_debug_module_that_never_answers_is_no_target() {
    assert!(matches!(
        DebugModule::attach(rv32().with_version(0)),
        Err(Error::NoTarget(_))
    ));
}

#[test]
fn harts_halt_step_and_resume() {
    let (mut module, sim) = over_jtag(SimDtm::new(rv32(), GD32VF_DTM));
    assert!(module.status().unwrap().running);
    module.halt().unwrap();
    assert!(module.status().unwrap().halted);
    assert_eq!(module.halt_cause().unwrap(), HaltCause::HaltRequest);
    module.write_register(Register::Pc, RAM + 0x100).unwrap();
    module.step().unwrap();
    assert_eq!(module.read_register(Register::Pc).unwrap(), RAM + 0x104);
    assert_eq!(module.halt_cause().unwrap(), HaltCause::Step);
    assert_eq!(module.read_csr(csr::DCSR).unwrap() & dcsr::STEP, 0);
    module.resume().unwrap();
    assert!(module.status().unwrap().running);
    assert_eq!(sim.lock().unwrap().hart(0).pc, RAM + 0x104);
    // Resuming a running hart is harmless; stepping one is refused.
    module.resume().unwrap();
    assert!(matches!(module.step(), Err(Error::Target(_))));
}

#[test]
fn registers_need_a_halted_hart() {
    let mut module = direct(rv32());
    let e = module.read_register(Register::Gpr(10)).unwrap_err();
    assert!(e.to_string().contains("halted"), "{e}");
}

#[test]
fn general_purpose_registers_on_32_and_64_bit_harts() {
    let mut module = direct(rv32());
    module.halt().unwrap();
    assert_eq!(module.xlen().unwrap(), 32);
    module
        .write_register(Register::Gpr(10), 0x1234_5678)
        .unwrap();
    module.write_register(Register::Gpr(0), 5).unwrap();
    assert_eq!(
        module.read_register(Register::Gpr(10)).unwrap(),
        0x1234_5678
    );
    assert_eq!(module.read_register(Register::Gpr(0)).unwrap(), 0);

    let mut module = direct(SimDebugModule::new(vec![SimHart::rv64()]));
    module.halt().unwrap();
    assert_eq!(module.xlen().unwrap(), 64);
    module
        .write_register(Register::Gpr(31), 0x1122_3344_5566_7788)
        .unwrap();
    assert_eq!(
        module.read_register(Register::Gpr(31)).unwrap(),
        0x1122_3344_5566_7788
    );
    assert_eq!(
        module.read_register(Register::Csr(csr::MISA)).unwrap() >> 62,
        2
    );
}

#[test]
fn harts_without_a_floating_point_unit_say_so() {
    let mut module = direct(rv32());
    module.halt().unwrap();
    assert!(matches!(
        module.read_register(Register::Fpr(0)),
        Err(Error::Unsupported(_))
    ));
}

fn csr_round_trip(hart: SimHart) {
    let mut module = direct(SimDebugModule::new(vec![hart, SimHart::rv32()]));
    module.select_hart(1).unwrap();
    module.halt().unwrap();
    module.write_register(Register::Gpr(8), 0xAAAA).unwrap();
    module.write_register(Register::Gpr(9), 0xBBBB).unwrap();
    assert_eq!(module.read_csr(csr::MHARTID).unwrap(), 1);
    module.write_csr(0x341, RAM + 0x40).unwrap();
    assert_eq!(module.read_csr(0x341).unwrap(), RAM + 0x40);
    assert!(matches!(module.read_csr(0x7C0), Err(Error::Target(_))));
    // Program-buffer code borrows s0 and s1, and gives them back.
    assert_eq!(module.read_register(Register::Gpr(8)).unwrap(), 0xAAAA);
    assert_eq!(module.read_register(Register::Gpr(9)).unwrap(), 0xBBBB);
}

#[test]
fn csrs_by_abstract_command() {
    csr_round_trip(SimHart::rv32());
}

#[test]
fn csrs_by_program_buffer_where_abstract_access_stops_at_gprs() {
    let module = SimDebugModule::new(vec![
        SimHart::rv32(),
        SimHart::rv32().without_abstract_csr(),
    ]);
    let mut module = direct(module);
    module.select_hart(1).unwrap();
    module.halt().unwrap();
    module.write_register(Register::Gpr(8), 0xAAAA).unwrap();
    module.write_register(Register::Gpr(9), 0xBBBB).unwrap();
    assert_eq!(module.read_csr(csr::MHARTID).unwrap(), 1);
    module.write_csr(0x341, RAM + 0x40).unwrap();
    assert_eq!(module.read_csr(0x341).unwrap(), RAM + 0x40);
    assert!(matches!(module.read_csr(0x7C0), Err(Error::Target(_))));
    assert_eq!(module.read_register(Register::Gpr(8)).unwrap(), 0xAAAA);
    assert_eq!(module.read_register(Register::Gpr(9)).unwrap(), 0xBBBB);
    // Halt, step and triggers all go through CSRs.
    module.write_register(Register::Pc, RAM).unwrap();
    module.step().unwrap();
    assert_eq!(module.read_register(Register::Pc).unwrap(), RAM + 4);
    let breakpoint = Trigger {
        kind: TriggerKind::Execute,
        address: RAM + 8,
        len: 1,
    };
    module.set_trigger(0, &breakpoint).unwrap();
    assert_eq!(module.trigger(0).unwrap(), Some(breakpoint));
}

#[test]
fn the_selected_hart_runs_independently() {
    let mut module = direct(SimDebugModule::new(vec![SimHart::rv32(), SimHart::rv32()]));
    module.select_hart(1).unwrap();
    module.halt().unwrap();
    assert_eq!(module.selected_hart(), 1);
    module.select_hart(0).unwrap();
    assert!(module.status().unwrap().running);
    assert!(matches!(
        module.select_hart(2),
        Err(Error::InvalidArgument(_))
    ));
}

fn memory_round_trip(module: &mut DebugModule<impl Dmi>, sim: impl Fn() -> Vec<u8>) {
    let data: Vec<u8> = (0..40u8).collect();
    module.write_bytes(RAM + 0x101, &data).unwrap();
    let mut back = vec![0; 40];
    module.read_bytes(RAM + 0x101, &mut back).unwrap();
    assert_eq!(back, data);
    assert_eq!(&sim()[0x101..0x101 + 40], &data[..]);
    module
        .write_block_u16(RAM + 0x200, &[0xA1B2, 0xC3D4])
        .unwrap();
    let mut halves = [0; 2];
    module.read_block_u16(RAM + 0x200, &mut halves).unwrap();
    assert_eq!(halves, [0xA1B2, 0xC3D4]);
    assert_eq!(module.read_u32(RAM + 0x200).unwrap(), 0xC3D4_A1B2);
    assert!(matches!(
        module.read_u32(RAM + 2),
        Err(Error::Unaligned { .. })
    ));
}

#[test]
fn memory_through_the_system_bus_while_harts_run() {
    let (mut module, sim) = over_jtag(SimDtm::new(rv32(), GD32VF_DTM));
    memory_round_trip(&mut module, || {
        sim.lock().unwrap().read_memory(RAM, 0x400).unwrap()
    });
    assert!(module.status().unwrap().running);
    assert_eq!(sim.lock().unwrap().commands(), 0);
}

#[test]
fn memory_through_the_program_buffer_of_a_halted_hart() {
    let dtm = SimDtm::new(rv32().without_system_bus(), GD32VF_DTM);
    let (mut module, sim) = over_jtag(dtm);
    assert!(matches!(module.read_u32(RAM), Err(Error::Target(_))));
    module.halt().unwrap();
    module.write_register(Register::Gpr(8), 0xAAAA).unwrap();
    module.write_register(Register::Gpr(9), 0xBBBB).unwrap();
    memory_round_trip(&mut module, || {
        sim.lock().unwrap().read_memory(RAM, 0x400).unwrap()
    });
    assert_eq!(module.read_register(Register::Gpr(8)).unwrap(), 0xAAAA);
    assert_eq!(module.read_register(Register::Gpr(9)).unwrap(), 0xBBBB);
}

#[test]
fn a_one_word_program_buffer_relies_on_its_implicit_ebreak() {
    let mut module = direct(rv32().without_system_bus().with_progbuf(1, true));
    module.halt().unwrap();
    module.write_u32(RAM + 8, 0x0102_0304).unwrap();
    assert_eq!(module.read_u32(RAM + 8).unwrap(), 0x0102_0304);
    let mut no_room = direct(rv32().without_system_bus().with_progbuf(1, false));
    no_room.halt().unwrap();
    assert!(matches!(no_room.read_u32(RAM), Err(Error::Unsupported(_))));
}

#[test]
fn memory_on_a_64_bit_hart_through_the_program_buffer() {
    let mut module = direct(
        SimDebugModule::new(vec![SimHart::rv64()])
            .without_system_bus()
            .with_memory(0x1_0000_0000, 0x100),
    );
    module.halt().unwrap();
    module.write_u32(0x1_0000_0010, 0x8765_4321).unwrap();
    // Word loads zero-extend on RV64, so the top bit does not spread.
    assert_eq!(module.read_u32(0x1_0000_0010).unwrap(), 0x8765_4321);
}

#[test]
fn a_slow_system_bus_is_waited_for() {
    // The bus is slower than any batch: one that takes 3 operations finishes while later
    // operations of a batch arrive, and one that takes 200 outlasts them.
    for bus_time in [1, 3, 20, 200] {
        let dtm = SimDtm::new(rv32().with_bus_time(bus_time), GD32VF_DTM);
        let (mut module, sim) = over_jtag(dtm);
        let base = 0x8000_0100;
        let words: Vec<u32> = (0..100).map(|i| 0x0101_0101 * i).collect();
        module.write_block_u32(base, &words).unwrap();
        let mut back = vec![0; words.len()];
        module.read_block_u32(base, &mut back).unwrap();
        assert_eq!(back, words, "{bus_time}");
        module.write_bytes(base + 1, &[1, 2, 3]).unwrap();
        let mut bytes = [0; 4];
        module.read_bytes(base, &mut bytes).unwrap();
        assert_eq!(bytes, [0, 1, 2, 3], "{bus_time}");

        // Errors still show, and don't stop the next access.
        assert!(matches!(
            module.write_u32(0x1000, 1),
            Err(Error::MemoryFault {
                address: 0x1000,
                ..
            })
        ));
        assert_eq!(module.read_u32(base + 4).unwrap(), words[1]);
        drop(sim);
    }
}

#[test]
fn a_lone_access_to_a_slow_bus_happens_once() {
    let mut module = direct(rv32().with_bus_time(5));
    module.write_u32(0x8000_0100, 7).unwrap();
    assert_eq!(module.dmi().bus_accesses(), 1);
    // A peripheral's register may change when it is read.
    assert_eq!(module.read_u32(0x8000_0100).unwrap(), 7);
    assert_eq!(module.dmi().bus_accesses(), 2);
}

#[test]
fn a_bus_that_stays_busy_times_out() {
    let mut module =
        direct(rv32().with_bus_time(usize::MAX)).with_timeout(Duration::from_millis(20));
    assert!(matches!(
        module.write_u32(0x8000_0100, 7),
        Err(Error::Timeout(_))
    ));
}

#[test]
fn code_written_by_the_debugger_is_fetched_again() {
    let runs_new_code = |sim: SimDebugModule, step: bool| {
        let mut module = direct(sim);
        module.halt().unwrap();
        module.write_register(Register::Gpr(S0), 0x1234).unwrap();
        module.write_u32(0x8000_0000, 0x0000_0013).unwrap();
        assert!(module.dmi().hart(0).code_is_stale());
        if step {
            module.step().unwrap();
        } else {
            module.resume().unwrap();
            assert!(!module.status().unwrap().halted);
            module.halt().unwrap();
        }
        assert_eq!(module.read_register(Register::Gpr(S0)).unwrap(), 0x1234);
        !module.dmi().hart(0).code_is_stale()
    };
    for step in [false, true] {
        assert!(runs_new_code(rv32(), step));
        assert!(runs_new_code(rv32().without_system_bus(), step));
        assert!(runs_new_code(rv32().with_progbuf(1, true), step));
        // Without fence.i, or a program buffer to run it from, the hart still runs.
        let no_fence_i = SimDebugModule::new(vec![SimHart::rv32().without_fence_i()]);
        assert!(!runs_new_code(no_fence_i, step));
        assert!(!runs_new_code(rv32().with_progbuf(0, false), step));
    }

    // Every hart may have the old code, and one that has nothing new runs no fence.
    let mut module = direct(SimDebugModule::new(vec![SimHart::rv32(); 2]));
    module.write_u32(0x8000_0000, 0x0000_0013).unwrap();
    for index in [0, 1] {
        module.select_hart(index).unwrap();
        module.halt().unwrap();
        module.resume().unwrap();
        assert!(!module.dmi().hart(index as usize).code_is_stale());
    }
    module.halt().unwrap();
    let before = module.dmi().commands();
    module.resume().unwrap();
    let plain = module.dmi().commands() - before;
    module.halt().unwrap();
    module.write_u32(0x8000_0000, 0x0000_0013).unwrap();
    let before = module.dmi().commands();
    module.resume().unwrap();
    assert_eq!(module.dmi().commands() - before, plain + 2);
}

#[test]
fn unmapped_memory_is_an_error_that_clears() {
    let mut module = direct(rv32());
    let e = module.read_u32(0x4000_0000).unwrap_err();
    assert!(
        matches!(
            e,
            Error::MemoryFault {
                address: 0x4000_0000,
                ..
            }
        ),
        "{e}"
    );
    assert_eq!(module.read_u32(RAM).unwrap(), 0);

    let mut module = direct(rv32().without_system_bus());
    module.halt().unwrap();
    let e = module.write_u32(0x4000_0000, 1).unwrap_err();
    assert!(
        matches!(
            e,
            Error::MemoryFault {
                address: 0x4000_0000,
                ..
            }
        ),
        "{e}"
    );
    module.write_u32(RAM, 7).unwrap();
    assert_eq!(module.read_u32(RAM).unwrap(), 7);
}

#[test]
fn addresses_past_the_bus_are_out_of_range() {
    let mut module = direct(rv32().without_system_bus());
    module.halt().unwrap();
    assert!(matches!(
        module.read_u32(0x1_0000_0000),
        Err(Error::AddressOutOfRange(_))
    ));
}

#[test]
fn triggers_halt_on_addresses_and_ranges() {
    let (mut module, sim) = over_jtag(SimDtm::new(rv32(), GD32VF_DTM));
    module.halt().unwrap();
    assert_eq!(module.trigger_count().unwrap(), 4);
    let breakpoint = Trigger {
        kind: TriggerKind::Execute,
        address: RAM + 0x200,
        len: 1,
    };
    let watchpoint = Trigger {
        kind: TriggerKind::Store,
        address: RAM + 0x1000,
        len: 8,
    };
    module.set_trigger(0, &breakpoint).unwrap();
    module.set_trigger(1, &watchpoint).unwrap();
    let (tdata1, tdata2) = sim.lock().unwrap().hart(0).trigger(0);
    assert_eq!(tdata2, RAM + 0x200);
    // mcontrol, dmode, action 1, M, S and U, execute.
    assert_eq!(tdata1, 0x2800_105C);
    // An 8-byte range: match 1, with tdata2's low bits marking the size.
    let (tdata1, tdata2) = sim.lock().unwrap().hart(0).trigger(1);
    assert_eq!((tdata1 >> 7) & 0xF, 1);
    assert_eq!(tdata2, RAM + 0x1003);
    assert_eq!(module.trigger(0).unwrap(), Some(breakpoint));
    assert_eq!(module.trigger(1).unwrap(), Some(watchpoint));
    module.clear_trigger(1).unwrap();
    assert_eq!(module.trigger(1).unwrap(), None);
    assert!(matches!(
        module.set_trigger(4, &breakpoint),
        Err(Error::InvalidArgument(_))
    ));
    let misaligned = Trigger {
        address: RAM + 4,
        ..watchpoint
    };
    assert!(matches!(
        module.set_trigger(1, &misaligned),
        Err(Error::InvalidArgument(_))
    ));
    module.resume().unwrap();
    sim.lock().unwrap().hit(0, RAM + 0x200, 2);
    module.wait_for_halt().unwrap();
    assert_eq!(module.halt_cause().unwrap(), HaltCause::Trigger);
    assert_eq!(module.read_register(Register::Pc).unwrap(), RAM + 0x200);
}

#[test]
fn acknowledging_a_reset_clears_have_reset() {
    let mut module = direct(rv32());
    module.reset(false).unwrap();
    assert!(!module.status().unwrap().have_reset);
    module.halt().unwrap();
    // A reset the debugger did not ask for, as from a watchdog.
    module
        .dmi()
        .write(dm::DMCONTROL, dmcontrol::DMACTIVE | dmcontrol::NDMRESET)
        .unwrap();
    module
        .dmi()
        .write(dm::DMCONTROL, dmcontrol::DMACTIVE)
        .unwrap();
    assert!(module.status().unwrap().have_reset);
    module.acknowledge_reset().unwrap();
    assert!(!module.status().unwrap().have_reset);
}

#[test]
fn a_hart_without_triggers_has_none() {
    let mut module = direct(SimDebugModule::new(vec![SimHart::rv32().with_triggers(0)]));
    module.halt().unwrap();
    assert_eq!(module.trigger_count().unwrap(), 0);
}

#[test]
fn ebreak_can_be_made_to_halt() {
    let (mut module, sim) = over_jtag(SimDtm::new(rv32(), GD32VF_DTM));
    module.halt().unwrap();
    module.set_ebreak_halts(true).unwrap();
    let bits = dcsr::EBREAKM | dcsr::EBREAKS | dcsr::EBREAKU;
    assert_eq!(sim.lock().unwrap().hart(0).csrs[&csr::DCSR] & bits, bits);
    module.set_ebreak_halts(false).unwrap();
    assert_eq!(sim.lock().unwrap().hart(0).csrs[&csr::DCSR] & bits, 0);
}

#[test]
fn reset_halts_at_the_reset_vector_or_runs() {
    let hart = SimHart::rv32().with_reset_vector(RAM + 0x80);
    let (mut module, _) = over_jtag(SimDtm::new(SimDebugModule::new(vec![hart]), GD32VF_DTM));
    module.halt().unwrap();
    module.write_register(Register::Gpr(10), 5).unwrap();
    module.reset(true).unwrap();
    let status = module.status().unwrap();
    assert!(status.halted && !status.have_reset, "{status:?}");
    assert_eq!(module.halt_cause().unwrap(), HaltCause::ResetHaltRequest);
    assert_eq!(module.read_register(Register::Pc).unwrap(), RAM + 0x80);
    assert_eq!(module.read_register(Register::Gpr(10)).unwrap(), 0);
    module.reset(false).unwrap();
    assert!(module.status().unwrap().running);
}

#[test]
fn reset_halts_with_a_held_halt_request_where_there_is_no_reset_halt() {
    let mut module = direct(rv32().without_reset_halt_request());
    module.reset(true).unwrap();
    assert!(module.status().unwrap().halted);
    assert_eq!(module.halt_cause().unwrap(), HaltCause::HaltRequest);
    assert_eq!(module.read_register(Register::Pc).unwrap(), RAM);
}

/// A Debug Module whose registers appear in memory at `BASE`, four bytes apart, as
/// behind an Arm APB-AP.
struct Mapped(SimDebugModule);

const BASE: u64 = 0x1000;

impl MemoryAccess for Mapped {
    fn read_block_u32(&mut self, address: u64, out: &mut [u32]) -> Result<()> {
        for (i, o) in out.iter_mut().enumerate() {
            let register = ((address - BASE) / 4) as u32 + i as u32;
            *o = self.0.dmi_read(register).unwrap();
        }
        Ok(())
    }

    fn write_block_u32(&mut self, address: u64, data: &[u32]) -> Result<()> {
        for (i, &value) in data.iter().enumerate() {
            let register = ((address - BASE) / 4) as u32 + i as u32;
            self.0.dmi_write(register, value);
        }
        Ok(())
    }
}

#[test]
fn a_memory_mapped_debug_module_works_the_same() {
    let mut module = DebugModule::attach(MemoryDmi::new(Mapped(rv32()), BASE)).unwrap();
    module.halt().unwrap();
    module.write_register(Register::Pc, RAM + 0x10).unwrap();
    module.step().unwrap();
    assert_eq!(module.read_register(Register::Pc).unwrap(), RAM + 0x14);
    module.write_u32(RAM, 0x5555_AAAA).unwrap();
    assert_eq!(
        module
            .into_dmi()
            .into_memory()
            .0
            .read_memory(RAM, 4)
            .unwrap(),
        0x5555_AAAAu32.to_le_bytes()
    );
}

#[test]
fn a_cmsis_dap_probe_reaches_the_harts() {
    let dtm = SimDtm::new(rv32(), GD32VF_DTM).with_required_idle(3, 0);
    let chain = SimChain::new(vec![tap(dtm), tap(BasicTap::new(5, GD32VF_BSC))]);
    let mut dap = CmsisDap::new(DapSim::new(chain, 64, 4)).unwrap();
    dap.connect(Wire::Jtag).unwrap();
    let mut chain = JtagChain::new(dap);
    let scan = chain.scan_chain().unwrap();
    let dtm = JtagDtm::find(chain, &scan).unwrap();
    let mut module = DebugModule::attach(dtm).unwrap();
    module.halt().unwrap();
    module.write_register(Register::Gpr(1), RAM + 0x44).unwrap();
    assert_eq!(module.read_register(Register::Gpr(1)).unwrap(), RAM + 0x44);
    let words: Vec<u32> = (0..100).map(|i| i * 0x0101_0101).collect();
    module.write_block_u32(RAM + 0x400, &words).unwrap();
    let mut back = vec![0; 100];
    module.read_block_u32(RAM + 0x400, &mut back).unwrap();
    assert_eq!(back, words);
}

#[test]
fn register_names() {
    assert_eq!(Register::from_name("a0"), Some(Register::Gpr(10)));
    assert_eq!(Register::from_name("fp"), Some(Register::Gpr(8)));
    assert_eq!(Register::from_name("X31"), Some(Register::Gpr(31)));
    assert_eq!(Register::from_name("f3"), Some(Register::Fpr(3)));
    assert_eq!(Register::from_name("pc"), Some(Register::Pc));
    assert_eq!(Register::from_name("dpc"), Some(Register::Csr(0x7B1)));
    assert_eq!(Register::from_name("csr0x300"), Some(Register::Csr(0x300)));
    assert_eq!(Register::from_name("csr768"), Some(Register::Csr(0x300)));
    assert_eq!(Register::from_name("x32"), None);
    assert_eq!(Register::from_name("csr0x1000"), None);
    assert_eq!(Register::Csr(0x300).name(), "mstatus");
    assert_eq!(Register::Csr(0x123).name(), "csr0x123");
    assert_eq!(Register::Gpr(2).to_string(), "sp");
    assert_eq!(Register::core().len(), 33);
    for reg in Register::core() {
        assert_eq!(Register::from_name(&reg.name()), Some(reg));
    }
}

#[test]
fn program_buffer_instructions_encode_as_the_isa_says() {
    assert_eq!(inst::load(9, 8, 4, 32), 0x0004_2483); // lw s1, 0(s0)
    assert_eq!(inst::load(9, 8, 1, 32), 0x0004_4483); // lbu s1, 0(s0)
    assert_eq!(inst::load(9, 8, 2, 32), 0x0004_5483); // lhu s1, 0(s0)
    assert_eq!(inst::load(9, 8, 4, 64), 0x0004_6483); // lwu s1, 0(s0)
    assert_eq!(inst::load(9, 8, 8, 64), 0x0004_3483); // ld s1, 0(s0)
    assert_eq!(inst::store(9, 8, 4), 0x0094_2023); // sw s1, 0(s0)
    assert_eq!(inst::store(9, 8, 1), 0x0094_0023); // sb s1, 0(s0)
    assert_eq!(inst::store(9, 8, 2), 0x0094_1023); // sh s1, 0(s0)
    assert_eq!(inst::store(9, 8, 8), 0x0094_3023); // sd s1, 0(s0)
    assert_eq!(inst::csrr(8, csr::DCSR), 0x7B00_2473); // csrr s0, dcsr
    assert_eq!(inst::csrw(csr::DCSR, 8), 0x7B04_1073); // csrw dcsr, s0
}
