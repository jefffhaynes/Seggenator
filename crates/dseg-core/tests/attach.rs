//! What attaching under reset and detaching leave in the target's debug registers, checked
//! against the simulator.

use dseg_core::cortex_m::{DEMCR_VC_CORERESET, DHCSR_C_DEBUGEN, VectorCatch, dfsr, fpb};
use dseg_core::sim::{SharedSim, SimTarget};
use dseg_core::target::{AttachOptions, Target};

const DHCSR: u32 = 0xE000_EDF0;
const DEMCR: u32 = 0xE000_EDFC;
const DFSR: u32 = 0xE000_ED30;
const RESET_VECTOR: u32 = 0x0800_0101;

/// A free-running simulated core whose vector table points at `RESET_VECTOR`.
fn sim() -> SharedSim {
    let mut target = SimTarget::free_running();
    target.poke(0x0, 0x2000_8000);
    target.poke(0x4, RESET_VECTOR);
    SharedSim::new(target)
}

#[test]
fn connecting_under_reset_halts_before_the_firmware_runs() {
    let sim = sim();
    let options = AttachOptions {
        connect_under_reset: true,
        ..Default::default()
    };
    let _target = Target::attach(sim.clone(), &options).unwrap();
    let mut sim = sim.lock();
    assert_eq!(sim.resets, 1, "reset is released exactly once");
    assert!(sim.is_halted(), "the core must not run after reset");
    assert_eq!(sim.core_register(15), RESET_VECTOR & !1);
    assert_ne!(sim.bus_read(DFSR) & dfsr::VCATCH, 0);
    assert_eq!(
        sim.bus_read(DEMCR) & DEMCR_VC_CORERESET,
        0,
        "reset catch is put back as it was"
    );
}

#[test]
fn detaching_hands_the_core_back_to_the_firmware() {
    let sim = sim();
    let mut target = Target::attach(sim.clone(), &AttachOptions::default()).unwrap();
    {
        let mut core = target.core(0).unwrap();
        core.enable_debug().unwrap();
        core.set_vector_catch(VectorCatch::ALL_FAULTS).unwrap();
        let info = fpb::info(core.memory()).unwrap();
        fpb::set_enabled(core.memory(), true).unwrap();
        fpb::set_comparator(core.memory(), &info, 0, 0x0800_0200).unwrap();
        core.halt().unwrap();
    }
    target.detach(false).unwrap();

    let mut sim = sim.lock();
    assert!(!sim.is_halted(), "a halted core is let run");
    assert_eq!(sim.bus_read(DHCSR) & DHCSR_C_DEBUGEN, 0);
    assert_eq!(sim.bus_read(DEMCR) & 0xFF1, 0, "no vector catch left");
    assert_eq!(sim.bus_read(fpb::FP_CTRL) & 1, 0, "FPB off");
    assert_eq!(sim.bus_read(fpb::FP_COMP0), 0, "comparator cleared");
    assert!(!sim.debug_power_requested());

    // A fault after the debugger has gone runs the firmware's handler, not a halt.
    sim.raise_fault(3, 0x0800_0300, 0, 1 << 30);
    assert!(!sim.is_halted());
}

#[test]
fn detaching_can_leave_a_halted_core_halted() {
    let sim = sim();
    let mut target = Target::attach(sim.clone(), &AttachOptions::default()).unwrap();
    {
        let mut core = target.core(0).unwrap();
        core.set_vector_catch(VectorCatch::ALL_FAULTS).unwrap();
        core.halt().unwrap();
    }
    target.detach(true).unwrap();

    let mut sim = sim.lock();
    assert!(sim.is_halted());
    assert_ne!(sim.bus_read(DHCSR) & DHCSR_C_DEBUGEN, 0);
    assert_eq!(sim.bus_read(DEMCR) & 0xFF1, 0, "no vector catch left");
    assert!(
        sim.debug_power_requested(),
        "the halt needs the debug domain"
    );
}

#[test]
fn detaching_a_running_core_turns_halting_debug_off() {
    let sim = sim();
    let mut target = Target::attach(sim.clone(), &AttachOptions::default()).unwrap();
    target.core(0).unwrap().enable_debug().unwrap();
    target.detach(true).unwrap();
    let mut sim = sim.lock();
    assert!(!sim.is_halted());
    assert_eq!(sim.bus_read(DHCSR) & DHCSR_C_DEBUGEN, 0);
    assert!(!sim.debug_power_requested());
}

#[test]
fn a_failed_attach_under_reset_releases_the_reset() {
    let sim = sim();
    // Access-port transfers fault, so finding the core fails while reset is held.
    sim.lock().debug_closed = true;
    let options = AttachOptions {
        connect_under_reset: true,
        ..Default::default()
    };
    assert!(Target::attach(sim.clone(), &options).is_err());
    let sim = sim.lock();
    assert!(!sim.reset_asserted(), "the board is not left held in reset");
    assert!(!sim.debug_power_requested());
    assert!(!sim.is_connected(), "the probe lets go of the debug port");
}

#[test]
fn a_failed_identification_hands_the_core_back() {
    let sim = sim();
    // The core is found and halted out of reset, then identification fails.
    let options = AttachOptions {
        connect_under_reset: true,
        chip: Some("nRF52840".into()),
        ..Default::default()
    };
    assert!(Target::attach(sim.clone(), &options).is_err());
    let mut sim = sim.lock();
    assert!(!sim.reset_asserted());
    assert!(!sim.is_halted(), "the core is let run");
    assert_eq!(sim.bus_read(DHCSR) & DHCSR_C_DEBUGEN, 0);
    assert_eq!(sim.bus_read(DEMCR) & 0xFF1, 0, "no vector catch left");
    assert!(!sim.debug_power_requested());
}
