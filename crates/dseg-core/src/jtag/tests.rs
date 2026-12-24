use dseg_proto::Wire;

use super::*;
use crate::cmsis_dap::CmsisDap;
use crate::cmsis_dap::sim::DapSim;
use crate::jlink::JLink;
use crate::jlink::sim::JLinkSim;
use crate::sim::SimTarget;
use crate::sim::jtag::{BasicTap, SimChain, SimTap};

/// IDCODE of a Cortex-M3 or M4 JTAG-DP.
const ARM_JTAG_DP: u32 = 0x4BA0_0477;
/// IDCODE of an STM32F4 boundary-scan TAP.
const ST_BSC: u32 = 0x0641_3041;
/// IDCODE of SiFive's FE310 RISC-V debug transport module.
const SIFIVE_DTM: u32 = 0x10E3_1913;

fn chain(taps: Vec<Box<dyn SimTap>>) -> JtagChain<SimChain> {
    let mut sim = SimChain::new(taps);
    sim.connect(Wire::Jtag).unwrap();
    JtagChain::new(sim)
}

fn tap(t: BasicTap) -> Box<dyn SimTap> {
    Box::new(t)
}

/// An STM32F4's chain: the JTAG-DP nearest TDO, the boundary-scan TAP behind it.
fn stm32_taps() -> Vec<Box<dyn SimTap>> {
    vec![
        tap(BasicTap::new(4, ARM_JTAG_DP).with_idcode_instruction(0xE)),
        tap(BasicTap::new(5, ST_BSC)),
    ]
}

#[test]
fn every_shortest_path_ends_in_its_state() {
    for from in TapState::ALL {
        for to in TapState::ALL {
            let path = from.path_to(to);
            let end = path.iter().fold(from, |state, &tms| state.next(tms));
            assert_eq!(end, to, "path from {from:?} to {to:?}");
            assert!(path.len() <= 8, "path from {from:?} to {to:?} is {path:?}");
        }
    }
    use TapState::*;
    assert_eq!(RunTestIdle.path_to(ShiftDr), [true, false, false]);
    assert_eq!(RunTestIdle.path_to(ShiftIr), [true, true, false, false]);
    assert_eq!(Exit1Ir.path_to(RunTestIdle), [true, false]);
}

#[test]
fn five_cycles_of_tms_high_reset_from_any_state() {
    for from in TapState::ALL {
        let end = (0..5).fold(from, |state, _| state.next(true));
        assert_eq!(end, TapState::TestLogicReset, "from {from:?}");
    }
}

#[test]
fn a_lone_arm_jtag_dp_is_found() {
    let mut chain = chain(vec![tap(
        BasicTap::new(4, ARM_JTAG_DP).with_idcode_instruction(0xE)
    )]);
    let scan = chain.scan_chain().unwrap();
    assert_eq!(scan.ir_total, 4);
    assert_eq!(
        scan.devices,
        [ChainDevice {
            idcode: Some(IdCode(ARM_JTAG_DP)),
            ir_len: Some(4),
        }]
    );
    let idcode = scan.devices[0].idcode.unwrap();
    assert_eq!(idcode.manufacturer(), 0x23B);
    assert_eq!(idcode.manufacturer_name(), Some("Arm"));
    assert_eq!(idcode.part(), 0xBA00);
    assert_eq!(idcode.version(), 4);
    assert_eq!(idcode.to_string(), "0x4ba00477");
    // The scan leaves the chain reset, with IDCODE selected again.
    assert_eq!(chain.state(), Some(TapState::RunTestIdle));
    assert_eq!(chain.probe().instruction(0), 0xE);
}

#[test]
fn an_stm32_chain_splits_by_its_capture_bits() {
    let mut chain = chain(stm32_taps());
    let scan = chain.scan_chain().unwrap();
    assert_eq!(scan.ir_total, 9);
    let found: Vec<_> = scan.devices.iter().map(|d| (d.idcode, d.ir_len)).collect();
    assert_eq!(
        found,
        [
            (Some(IdCode(ARM_JTAG_DP)), Some(4)),
            (Some(IdCode(ST_BSC)), Some(5)),
        ]
    );
    assert_eq!(
        scan.devices[1].idcode.unwrap().manufacturer_name(),
        Some("STMicroelectronics")
    );
}

#[test]
fn a_device_without_an_idcode_shows_as_bypass() {
    let mut chain = chain(vec![
        tap(BasicTap::new(5, SIFIVE_DTM)),
        tap(BasicTap::without_idcode(3)),
        tap(BasicTap::new(4, ARM_JTAG_DP)),
    ]);
    let scan = chain.scan_chain().unwrap();
    let found: Vec<_> = scan.devices.iter().map(|d| (d.idcode, d.ir_len)).collect();
    assert_eq!(
        found,
        [
            (Some(IdCode(SIFIVE_DTM)), Some(5)),
            (None, Some(3)),
            (Some(IdCode(ARM_JTAG_DP)), Some(4)),
        ]
    );
    assert_eq!(
        scan.devices[0].idcode.unwrap().manufacturer_name(),
        Some("SiFive")
    );
}

#[test]
fn misleading_capture_bits_give_way_to_known_lengths() {
    // Binary 100101 starts like two devices; the Arm JTAG-DP's known 4 bits leave 6 for it.
    let mut chain = chain(vec![
        tap(BasicTap::new(6, 0x1234_5679).with_capture_ir(0b10_0101)),
        tap(BasicTap::new(4, ARM_JTAG_DP)),
    ]);
    let scan = chain.scan_chain().unwrap();
    assert_eq!(scan.ir_total, 10);
    let lens: Vec<_> = scan.devices.iter().map(|d| d.ir_len).collect();
    assert_eq!(lens, [Some(6), Some(4)]);
}

#[test]
fn lengths_that_cannot_be_told_apart_stay_unknown() {
    let mut chain = chain(vec![
        tap(BasicTap::new(6, 0x1234_5679).with_capture_ir(0b10_0101)),
        tap(BasicTap::new(5, 0x2234_5679)),
    ]);
    let scan = chain.scan_chain().unwrap();
    assert_eq!(scan.ir_total, 11);
    let lens: Vec<_> = scan.devices.iter().map(|d| d.ir_len).collect();
    assert_eq!(lens, [None, None]);
    assert!(scan.position(1).is_err());
    // Knowing the lengths from elsewhere still reaches each device.
    let position = ChainPosition::new(&[6, 5], 1).unwrap();
    assert_eq!(position.ir_before, 6);
    assert_eq!(position.dr_before, 1);
}

#[test]
fn no_target_is_reported_as_such() {
    let mut low = JtagChain::new(SimChain::new(Vec::new()).stuck_tdo(false));
    low.probe().connect(Wire::Jtag).unwrap();
    assert!(matches!(low.scan_chain(), Err(Error::NoTarget(_))));

    let mut high = JtagChain::new(SimChain::new(Vec::new()).stuck_tdo(true));
    high.probe().connect(Wire::Jtag).unwrap();
    assert!(matches!(high.scan_chain(), Err(Error::NoTarget(_))));

    // An empty chain is a wire from TDI to TDO.
    let mut wire = chain(Vec::new());
    assert!(matches!(wire.scan_chain(), Err(Error::NoTarget(_))));
}

#[test]
fn scans_reach_one_device_with_the_others_in_bypass() {
    let mut chain = chain(vec![
        tap(BasicTap::new(4, ARM_JTAG_DP)),
        tap(BasicTap::new(5, SIFIVE_DTM).with_user_register(0x11, 41)),
        tap(BasicTap::new(6, 0x0000_0001)),
    ]);
    let scan = chain.scan_chain().unwrap();
    let position = scan.position(1).unwrap();
    assert_eq!(
        position,
        ChainPosition {
            ir_len: 5,
            ir_before: 4,
            ir_after: 6,
            dr_before: 1,
            dr_after: 1,
        }
    );

    let captured = chain.select(&position, 0x11).unwrap();
    assert_eq!(captured & 0b11, 0b01);
    assert_eq!(chain.probe().instruction(0), 0xF);
    assert_eq!(chain.probe().instruction(1), 0x11);
    assert_eq!(chain.probe().instruction(2), 0x3F);

    let first = 0x1AB_CDEF_0123u64;
    let out = chain
        .shift_device_dr(&position, &bits_of(first, 41), 41)
        .unwrap();
    assert_eq!(value_of(&out, 41), 0);
    let out = chain
        .shift_device_dr(&position, &bits_of(0x42, 41), 41)
        .unwrap();
    assert_eq!(value_of(&out, 41), first);
}

#[test]
fn batched_scans_match_one_at_a_time() {
    let scans = [
        Scan::ir(bits_of(0x1E, 9), 9),
        Scan::dr(bits_of(0, 34), 34).then_idle(3),
        Scan::dr(bits_of(0x3_DEAD_BEEF, 34), 34),
        Scan::ir(bits_of(0x1FF, 9), 9),
        Scan::dr(bits_of(1, 2), 2),
    ];
    let mut batched = chain(stm32_taps());
    batched.reset().unwrap();
    let together = batched.scans(&scans).unwrap();

    let mut single = chain(stm32_taps());
    single.reset().unwrap();
    let apart: Vec<Vec<u8>> = scans
        .iter()
        .map(|scan| {
            let out = single.scans(std::slice::from_ref(scan)).unwrap();
            if scan.idle > 0 {
                single.idle(scan.idle).unwrap();
            }
            out.into_iter().next().unwrap()
        })
        .collect();
    assert_eq!(together, apart);
    // Instruction 0x1E selects IDCODE in both devices: the DP's comes out first.
    assert_eq!(value_of(&together[1], 32) as u32, ARM_JTAG_DP);
}

#[test]
fn a_one_bit_scan_works() {
    let mut chain = chain(vec![tap(BasicTap::without_idcode(2))]);
    let out = chain.shift_dr(&[1], 1).unwrap();
    assert_eq!(value_of(&out, 1), 0);
    let out = chain.shift_dr(&[0], 1).unwrap();
    assert_eq!(value_of(&out, 1), 0);
}

#[test]
fn an_unknown_state_is_reset_before_the_first_scan() {
    let mut chain = chain(stm32_taps());
    assert_eq!(chain.state(), None);
    let out = chain.shift_dr(&bits_of(0, 64), 64).unwrap();
    assert_eq!(value_of(&out, 32) as u32, ARM_JTAG_DP);
    assert_eq!(value_of(&bit_slice(&out, 32, 32), 32) as u32, ST_BSC);
}

#[test]
fn cmsis_dap_probes_carry_jtag_sequences() {
    let sim = DapSim::new(SimChain::new(stm32_taps()), 64, 4);
    let mut dap = CmsisDap::new(sim).unwrap();
    dap.connect(Wire::Jtag).unwrap();
    let mut chain = JtagChain::new(dap);
    let scan = chain.scan_chain().unwrap();
    let found: Vec<_> = scan.devices.iter().map(|d| (d.idcode, d.ir_len)).collect();
    assert_eq!(
        found,
        [
            (Some(IdCode(ARM_JTAG_DP)), Some(4)),
            (Some(IdCode(ST_BSC)), Some(5)),
        ]
    );
    // A 1,056-bit scan does not fit one 64-byte packet.
    let commands = chain.probe().transport().commands();
    assert!(commands > 10, "{commands} commands");
}

#[test]
fn j_links_carry_jtag_sequences() {
    // Room for 384 cycles a command, so the longest scans take several.
    let sim = JLinkSim::new(SimChain::new(stm32_taps())).with_max_mem_block(100);
    let mut link = JLink::new(sim, None, None).unwrap();
    assert!(
        link.info()
            .unwrap()
            .capabilities
            .contains(dseg_proto::Capabilities::JTAG)
    );
    link.connect(Wire::Jtag).unwrap();
    let mut chain = JtagChain::new(link);
    let scan = chain.scan_chain().unwrap();
    let found: Vec<_> = scan.devices.iter().map(|d| (d.idcode, d.ir_len)).collect();
    assert_eq!(
        found,
        [
            (Some(IdCode(ARM_JTAG_DP)), Some(4)),
            (Some(IdCode(ST_BSC)), Some(5)),
        ]
    );
    let counts = chain.probe().transport().jtag3_cycles().to_vec();
    assert!(counts.iter().all(|&n| n <= 384), "{counts:?}");
    assert!(counts.contains(&384), "{counts:?}");
    // Debug-port transfers need SWD.
    let link = chain.probe();
    assert!(matches!(
        link.transfer(&[dseg_proto::TransferOp::dp_read(0)], &mut Vec::new()),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn a_j_link_in_swd_mode_refuses_jtag_cycles() {
    let mut link = JLink::new(JLinkSim::new(SimTarget::new()), None, None).unwrap();
    link.connect(Wire::Swd).unwrap();
    assert!(matches!(
        link.jtag_sequence(&[JtagRun::tms(5, true)]),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn probes_without_raw_jtag_say_so() {
    let mut target = SimTarget::new();
    assert!(matches!(
        target.jtag_sequence(&[JtagRun::tms(5, true)]),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn bit_helpers_round_trip() {
    let bits = bits_of(0x1_2345_6789, 33);
    assert_eq!(bits.len(), 5);
    assert_eq!(value_of(&bits, 33), 0x1_2345_6789);
    assert_eq!(value_of(&bit_slice(&bits, 4, 8), 8), 0x78);
    assert!(bit(&bits, 32));
    assert!(!bit(&bits, 100));
}

#[test]
fn a_simulated_chain_shows_tdo_before_the_clock_that_samples_it() {
    let mut chain = SimChain::new(vec![
        tap(BasicTap::new(5, 0x1234_5679)),
        tap(BasicTap::new(4, ARM_JTAG_DP)),
    ]);
    // Test-Logic-Reset to Shift-DR, both IDCODEs with the last bit leaving for Exit1, and
    // the same again through the instruction registers.
    let to_shift_dr = [false, true, false, false];
    let to_shift_ir = [true, true, false, false];
    let path = to_shift_dr
        .into_iter()
        .chain((0..64).map(|i| i == 63))
        .chain([true])
        .chain(to_shift_ir)
        .chain((0..9).map(|i| i == 8))
        .chain([true, false]);
    for (i, tms) in path.enumerate() {
        let shown = chain.tdo();
        assert_eq!(chain.clock_cycle(tms, i % 3 == 0), shown, "clock {i}");
    }
    assert_eq!(chain.state(), TapState::RunTestIdle);
}
