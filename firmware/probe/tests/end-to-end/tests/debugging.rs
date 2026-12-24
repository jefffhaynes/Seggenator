//! Whole debugging tasks through the firmware.

use dseg_core::chips::{self, rp2040::TARGETSEL_CORE0};
use dseg_core::cmsis_dap::CmsisDap;
use dseg_core::flash::{self, ProgramOptions};
use dseg_core::sim::{Rp2040Sim, SharedSim, SimChip, SimTarget, Stm32F4Sim};
use dseg_core::target::{AttachOptions, Target};
use dseg_core::{Error, MemoryAccess, Probe};
use probe_end_to_end::Firmware;

type Dap = CmsisDap<Firmware>;

const RAM: u64 = 0x2000_0000;

fn open(sim: &SharedSim) -> Dap {
    CmsisDap::new(Firmware::new(sim.clone())).unwrap()
}

fn attach(dap: Dap, clock_hz: u32) -> Target<Dap> {
    let options = AttachOptions {
        clock_hz: Some(clock_hz),
        ..Default::default()
    };
    Target::attach(dap, &options).unwrap()
}

fn words(count: u32) -> Vec<u32> {
    (0..count).map(|i| i.wrapping_mul(0x9E37_79B9)).collect()
}

/// Writes and reads back 4 KiB of RAM.
fn round_trip(target: &mut Target<Dap>) {
    let written = words(1024);
    let mut read = vec![0; written.len()];
    let mut memory = target.memory().unwrap();
    memory.write_block_u32(RAM, &written).unwrap();
    memory.read_block_u32(RAM, &mut read).unwrap();
    assert!(read == written, "memory did not read back as written");
}

/// Fails if the firmware broke the SWD protocol anywhere since the target was attached.
fn check_wire(target: &mut Target<Dap>) {
    let wire = target.probe().transport().wire();
    assert_eq!(
        wire.contention, 0,
        "the probe drove SWDIO against the target"
    );
    // Attaching starts with the pattern that switches a debug port from JTAG to SWD, which is
    // no valid request to one that is in SWD already.
    assert_eq!(wire.protocol_errors, 1, "the target saw a broken request");
}

#[test]
fn the_probe_introduces_itself() {
    let mut dap = open(&SharedSim::new(SimTarget::new()));
    assert_eq!(dap.packet_size(), 512);
    assert_eq!(dap.packet_count(), 4);
    assert_eq!(dap.protocol_version(), Some("2.1.1"));
    assert!(dap.capabilities().swd());
    assert!(dap.capabilities().atomic_commands());
    let details = dap.details();
    assert_eq!(details.product.as_deref(), Some("probe-hs CMSIS-DAP"));
    assert_eq!(
        details.serial_number.as_deref(),
        Some("012345671234567823456789")
    );
}

#[test]
fn memory_reads_back_at_every_clock() {
    for clock_hz in [
        100_000, 400_000, 1_000_000, 2_000_000, 4_500_000, 9_000_000, 18_000_000, 36_000_000,
    ] {
        let mut target = attach(open(&SharedSim::new(SimTarget::new())), clock_hz);
        round_trip(&mut target);
        check_wire(&mut target);
    }
}

/// From what a short cable and a fast target take to the longest that the probe can cope with.
#[test]
fn memory_reads_back_at_the_fastest_clock_however_long_the_answers_take() {
    for nanoseconds in [11, 20, 31] {
        let mut firmware = Firmware::new(SharedSim::new(SimTarget::new()));
        firmware.set_round_trip(nanoseconds);
        let mut target = attach(CmsisDap::new(firmware).unwrap(), 36_000_000);
        round_trip(&mut target);
        check_wire(&mut target);
    }
}

#[test]
fn memory_reads_back_when_the_target_makes_the_probe_wait() {
    let mut target = attach(open(&SharedSim::new(SimTarget::new())), 9_000_000);
    target.probe().transport().wire().wait_every(Some(3));
    round_trip(&mut target);
    check_wire(&mut target);
    assert!(target.probe().transport().wire().waits > 500);
}

#[test]
fn memory_reads_back_through_a_slow_bus() {
    let mut target = attach(open(&SharedSim::new(SimTarget::new())), 18_000_000);
    target.probe().transport().wire().slow_access_port(300);
    round_trip(&mut target);
    check_wire(&mut target);
}

#[test]
fn a_target_that_never_stops_waiting_is_given_up_on() {
    let mut target = attach(open(&SharedSim::new(SimTarget::new())), 9_000_000);
    target.probe().transport().wire().inject_waits(u32::MAX);
    let before = target.probe().transport().seconds();
    target.read_u32(RAM).unwrap_err();
    let took = target.probe().transport().seconds() - before;
    assert!(took < 3.0, "it took {took:.1} s");

    // And the probe is as good as new afterwards.
    target.probe().transport().wire().cancel_waits();
    round_trip(&mut target);
    check_wire(&mut target);
}

#[test]
fn a_fault_is_reported_and_memory_works_once_it_is_cleared() {
    let sim = SharedSim::new(SimTarget::new());
    let mut target = attach(open(&sim), 9_000_000);
    sim.lock().debug_closed = true;
    target.read_u32(RAM).unwrap_err();
    sim.lock().debug_closed = false;
    target.memory().unwrap().recover().unwrap();
    round_trip(&mut target);
    check_wire(&mut target);
}

#[test]
fn a_missing_target_is_an_error_and_not_a_hang() {
    let sim = SharedSim::new(SimTarget::new());
    sim.lock().power_off();
    let failure = Target::attach(open(&sim), &AttachOptions::default()).unwrap_err();
    assert!(matches!(failure, Error::NoTarget(_)), "{failure}");
}

#[test]
fn connecting_under_reset_halts_before_the_program_runs() {
    let mut chip = SimTarget::free_running();
    chip.poke(0x0, 0x2000_8000);
    chip.poke(0x4, 0x0800_0101);
    let sim = SharedSim::new(chip);
    let options = AttachOptions {
        connect_under_reset: true,
        ..Default::default()
    };
    let mut target = Target::attach(open(&sim), &options).unwrap();
    check_wire(&mut target);
    let sim = sim.lock();
    assert_eq!(sim.resets, 1);
    assert!(sim.is_halted());
    assert_eq!(sim.core_register(15), 0x0800_0100);
}

#[test]
fn one_debug_port_of_several_on_the_same_wire_is_selected() {
    let sim = SimTarget::with_chip(SimChip::Rp2040(Rp2040Sim::new()));
    let mut target = attach(open(&SharedSim::new(sim)), 9_000_000);
    assert_eq!(target.description().name, "RP2040");
    assert_eq!(target.multidrop_target(), Some(TARGETSEL_CORE0));
    let wire = target.probe().transport().wire();
    assert!(wire.targetsels > 0);
    assert_eq!(wire.contention, 0);
}

#[test]
fn flash_is_programmed_and_verified() {
    let sim = SharedSim::new(SimTarget::with_chip(SimChip::Stm32F4(
        Stm32F4Sim::stm32f407(),
    )));
    let mut target = attach(open(&sim), 18_000_000);
    let description = target.description().clone();
    let image: Vec<u8> = words(5_000)
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();

    let mut driver = chips::flash_driver(&description).unwrap();
    let outcome = flash::program(
        &mut target.memory().unwrap(),
        driver.as_mut(),
        &description.memory,
        &[(0x0800_0000, &image)],
        &ProgramOptions::default(),
        &mut |_| {},
    )
    .unwrap();

    assert!(outcome.verified);
    check_wire(&mut target);
    let sim = sim.lock();
    let SimChip::Stm32F4(chip) = sim.chip() else {
        panic!("another chip");
    };
    assert!(chip.flash.bytes(0x0800_0000, image.len()) == image);
}
