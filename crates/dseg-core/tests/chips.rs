//! Chip detection and flash programming against the simulated chips in `dseg_core::sim`.

use dseg_core::MemoryAccess;
use dseg_core::chips;
use dseg_core::flash::{self, Outcome, Phase, ProgramOptions, Progress};
use dseg_core::sim::{Nrf52Sim, Rp2040Sim, SharedSim, SimChip, SimTarget, Stm32F4Sim, XipState};
use dseg_core::target::{AttachOptions, Target};

fn attach(chip: SimChip) -> (SharedSim, Target<SharedSim>) {
    let sim = SharedSim::new(SimTarget::with_chip(chip));
    let target = Target::attach(sim.clone(), &AttachOptions::default()).unwrap();
    (sim, target)
}

fn program<P: dseg_core::Probe>(
    target: &mut Target<P>,
    image: &[(u32, &[u8])],
    options: ProgramOptions,
) -> dseg_core::Result<(Outcome, Vec<Progress>)> {
    let description = target.description().clone();
    let mut driver = chips::flash_driver(&description).expect("a flash driver");
    let mut mem = target.memory()?;
    let mut progress = Vec::new();
    let outcome = flash::program(
        &mut mem,
        driver.as_mut(),
        &description.memory,
        image,
        &options,
        &mut |p| progress.push(p),
    )?;
    Ok((outcome, progress))
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

fn stm32(sim: &SharedSim) -> Stm32F4Sim {
    match sim.lock().chip() {
        SimChip::Stm32F4(chip) => chip.clone(),
        other => panic!("not an STM32F4: {other:?}"),
    }
}

fn nrf52(sim: &SharedSim) -> Nrf52Sim {
    match sim.lock().chip() {
        SimChip::Nrf52(chip) => chip.clone(),
        other => panic!("not an nRF52: {other:?}"),
    }
}

fn rp2040(sim: &SharedSim) -> Rp2040Sim {
    match sim.lock().chip() {
        SimChip::Rp2040(chip) => chip.clone(),
        other => panic!("not an RP2040: {other:?}"),
    }
}

#[test]
fn stm32f4_is_identified_with_its_sectors_and_guards() {
    let (_, target) = attach(SimChip::Stm32F4(Stm32F4Sim::stm32f407()));
    let d = target.description();
    assert_eq!(d.name, "STM32F405/407/415/417");
    assert_eq!(d.family.as_deref(), Some("stm32f4"));
    assert_eq!(d.cores[0].core_type, "Cortex-M4");
    let erase_sizes: Vec<_> = d.memory.iter().filter_map(|r| r.erase_size).collect();
    assert_eq!(erase_sizes, [0x4000, 0x1_0000, 0x2_0000]);
    assert!(d.guarded.iter().any(|g| g.start == 0x1FFF_C000));
    assert!(d.guarded.iter().any(|g| g.start == 0x4002_3C08));
}

#[test]
fn stm32f4_programs_erases_only_touched_sectors_and_relocks() {
    let (sim, mut target) = attach(SimChip::Stm32F4(Stm32F4Sim::stm32f407()));
    let image = pattern(70 * 1024, 7);
    let (outcome, progress) = program(
        &mut target,
        &[(0x0800_0000, &image)],
        ProgramOptions::default(),
    )
    .unwrap();
    let chip = stm32(&sim);
    assert_eq!(chip.flash.bytes(0x0800_0000, image.len()), image);
    // Sectors 0-3 (16 KiB each), 4 (64 KiB) and 5 (128 KiB) hold the 70 KiB.
    assert_eq!(
        outcome.sectors_erased, 0,
        "flash starts erased: {outcome:?}"
    );
    assert!(outcome.verified);
    assert!(chip.is_locked());
    assert!(chip.option_writes.is_empty());
    let phases: Vec<Phase> = progress.iter().map(|p| p.phase).collect();
    assert!(phases.contains(&Phase::Compare));
    assert!(phases.contains(&Phase::Program));
    assert!(phases.contains(&Phase::Verify));
    let last = progress.last().unwrap();
    assert_eq!((last.phase, last.done), (Phase::Verify, last.total));

    // A different image over programmed sectors erases exactly those sectors.
    let second = pattern(20 * 1024, 99);
    let (outcome, _) = program(
        &mut target,
        &[(0x0800_0000, &second)],
        ProgramOptions::default(),
    )
    .unwrap();
    let chip = stm32(&sim);
    assert_eq!(outcome.sectors_erased, 2);
    assert_eq!(
        chip.flash.erases,
        [(0x0800_0000, 0x4000), (0x0800_4000, 0x4000)]
    );
    assert_eq!(chip.flash.bytes(0x0800_0000, second.len()), second);
    // Bytes of a touched sector that the image does not cover are kept.
    assert_eq!(chip.flash.bytes(0x0800_5000, 0x3000), image[0x5000..0x8000]);
}

#[test]
fn unchanged_sectors_are_skipped() {
    let (sim, mut target) = attach(SimChip::Stm32F4(Stm32F4Sim::stm32f407()));
    let image = pattern(40 * 1024, 3);
    program(
        &mut target,
        &[(0x0800_0000, &image)],
        ProgramOptions::default(),
    )
    .unwrap();
    let programmed = stm32(&sim).flash.words_programmed;
    let (outcome, _) = program(
        &mut target,
        &[(0x0800_0000, &image)],
        ProgramOptions::default(),
    )
    .unwrap();
    assert_eq!(outcome.sectors_skipped, 3);
    assert_eq!(outcome.bytes_programmed, 0);
    assert_eq!(stm32(&sim).flash.words_programmed, programmed);
}

#[test]
fn stm32f4_dual_bank_sectors_use_the_bank_2_encoding() {
    let (sim, mut target) = attach(SimChip::Stm32F4(Stm32F4Sim::new(0x419, 2048)));
    assert_eq!(target.description().name, "STM32F427/429/437/439");
    match sim.lock().chip_mut() {
        SimChip::Stm32F4(chip) => {
            chip.flash.load(0x080F_F000, &[0; 0x2000]);
        }
        _ => unreachable!(),
    }
    let image = pattern(0x2000, 5);
    program(
        &mut target,
        &[(0x080F_F000, &image)],
        ProgramOptions::default(),
    )
    .unwrap();
    let chip = stm32(&sim);
    assert_eq!(
        chip.flash.erases,
        [(0x080E_0000, 0x2_0000), (0x0810_0000, 0x4000)]
    );
    assert_eq!(chip.flash.bytes(0x080F_F000, image.len()), image);
}

#[test]
fn stm32f4_erase_all_uses_a_mass_erase() {
    let (sim, mut target) = attach(SimChip::Stm32F4(Stm32F4Sim::stm32f407()));
    let options = ProgramOptions {
        erase_all: true,
        ..ProgramOptions::default()
    };
    let image = pattern(100, 1);
    program(&mut target, &[(0x0801_0000, &image)], options).unwrap();
    let chip = stm32(&sim);
    assert_eq!(chip.flash.erases, [(0x0800_0000, 1024 * 1024)]);
    assert_eq!(chip.flash.bytes(0x0801_0000, 100), image);
}

#[test]
fn nrf52_is_identified_from_the_ficr() {
    let (_, target) = attach(SimChip::Nrf52(Nrf52Sim::nrf52840()));
    let d = target.description();
    assert_eq!(d.name, "nRF52840");
    assert_eq!(d.vendor.as_deref(), Some("Nordic Semiconductor"));
    let flash = d.memory.iter().find(|r| r.name == "FLASH").unwrap();
    assert_eq!((flash.start, flash.size), (0, 1024 * 1024));
    let ram = d.memory.iter().find(|r| r.name == "RAM").unwrap();
    assert_eq!(ram.size, 256 * 1024);
    assert!(d.guarded.iter().any(|g| g.start == 0x1000_1208));
}

#[test]
fn nrf52_programs_pages_and_uicr() {
    let (sim, mut target) = attach(SimChip::Nrf52(Nrf52Sim::nrf52832()));
    match sim.lock().chip_mut() {
        SimChip::Nrf52(chip) => {
            chip.flash.load(0x1000, &[0x11; 0x2000]);
            // A UICR customer word the image does not touch.
            chip.uicr.load(0x1000_1080, &[0x42, 0, 0, 0]);
        }
        _ => unreachable!(),
    }
    let code = pattern(5000, 9);
    let nrffw = 0x0007_8000u32.to_le_bytes();
    let (outcome, _) = program(
        &mut target,
        &[(0x1000, &code), (0x1000_1014, &nrffw)],
        ProgramOptions::default(),
    )
    .unwrap();
    let chip = nrf52(&sim);
    assert_eq!(chip.flash.bytes(0x1000, code.len()), code);
    assert_eq!(chip.flash.bytes(0x1000 + 5000, 4), [0x11; 4]);
    assert_eq!(chip.flash.erases, [(0x1000, 0x1000), (0x2000, 0x1000)]);
    assert_eq!(chip.uicr.erases, [(0x1000_1000, 0x1000)]);
    assert_eq!(chip.uicr.bytes(0x1000_1014, 4), nrffw);
    assert_eq!(chip.uicr.bytes(0x1000_1080, 4), [0x42, 0, 0, 0]);
    assert_eq!(chip.ignored_writes, 0);
    assert_eq!(outcome.sectors_erased, 3);
    assert!(outcome.verified);
}

#[test]
fn nrf52_writes_approtect_back_first_after_erasing_the_uicr() {
    let (sim, mut target) = attach(SimChip::Nrf52(Nrf52Sim::nrf52840()));
    let approtect = [0x5A, 0xFF, 0xFF, 0xFF];
    match sim.lock().chip_mut() {
        SimChip::Nrf52(chip) => chip.uicr.load(0x1000_1208, &approtect),
        _ => unreachable!(),
    }
    let nrffw = 0x000F_4000u32.to_le_bytes();
    program(
        &mut target,
        &[(0x1000_1014, &nrffw)],
        ProgramOptions::default(),
    )
    .unwrap();
    let chip = nrf52(&sim);
    assert_eq!(chip.uicr.erases, [(0x1000_1000, 0x1000)]);
    // Nothing else is written between the erase and the rewrite of APPROTECT.
    assert_eq!(
        chip.uicr.program_log.first(),
        Some(&(0x1000_1208, u32::from_le_bytes(approtect)))
    );
    assert_eq!(chip.uicr.bytes(0x1000_1208, 4), approtect);
    assert_eq!(chip.uicr.bytes(0x1000_1014, 4), nrffw);
    assert_eq!(chip.ignored_writes, 0);
}

#[test]
fn rp2040_is_reached_over_multidrop_and_identified() {
    let (_, target) = attach(SimChip::Rp2040(Rp2040Sim::new()));
    let d = target.description();
    assert_eq!(d.name, "RP2040");
    assert_eq!(d.dpidr.0, 0x0BC1_2477);
    assert_eq!(
        target.multidrop_target(),
        Some(chips::rp2040::TARGETSEL_CORE0)
    );
    // The simulator has no second debug port, so only core 0 is found.
    assert_eq!(d.cores.len(), 1);
    assert_eq!(d.cores[0].core_type, "Cortex-M0+");
    assert_eq!(d.cores[0].breakpoints, 4);
    assert_eq!(d.cores[0].watchpoints, 2);
}

#[test]
fn rp2040_is_selected_again_after_losing_power() {
    let (sim, mut target) = attach(SimChip::Rp2040(Rp2040Sim::new()));
    sim.lock().power_off();
    assert!(target.reconnect().is_err());
    sim.lock().power_on();
    sim.lock().poke(0x2000_0000, 0x1234_5678);
    assert!(target.read_u32(0x2000_0000).is_err());
    target.reconnect().unwrap();
    assert_eq!(
        target.multidrop_target(),
        Some(chips::rp2040::TARGETSEL_CORE0)
    );
    assert_eq!(target.read_u32(0x2000_0000).unwrap(), 0x1234_5678);
}

#[test]
fn rp2040_programs_through_the_boot_rom() {
    let (sim, mut target) = attach(SimChip::Rp2040(Rp2040Sim::new()));
    let image = pattern(10_000, 4);
    let (outcome, _) = program(
        &mut target,
        &[(0x1000_0100, &image)],
        ProgramOptions::default(),
    )
    .unwrap();
    let chip = rp2040(&sim);
    assert!(chip.misuse.is_empty(), "{:?}", chip.misuse);
    assert_eq!(chip.flash.bytes(0x1000_0100, image.len()), image);
    assert!(outcome.verified);
    assert_eq!(chip.xip, XipState::CommandXip);
    assert_eq!(
        chip.rom_calls,
        [
            "IF", "EX", "FC", "CX", "IF", "EX", "RP", "RP", "RP", "FC", "CX"
        ]
    );

    // Reprogramming non-erased sectors erases them first.
    let second = pattern(300, 8);
    program(
        &mut target,
        &[(0x1000_0000, &second)],
        ProgramOptions::default(),
    )
    .unwrap();
    let chip = rp2040(&sim);
    assert!(chip.misuse.is_empty(), "{:?}", chip.misuse);
    assert_eq!(chip.flash.erases, [(0x1000_0000, 0x1000)]);
    assert_eq!(chip.flash.bytes(0x1000_0000, second.len()), second);
    assert_eq!(chip.flash.bytes(0x1000_0300, 0x100), image[0x200..0x300]);
}

#[test]
fn a_requested_chip_must_answer_as_one() {
    let sim = SharedSim::new(SimTarget::with_chip(SimChip::Stm32F4(
        Stm32F4Sim::stm32f407(),
    )));
    let options = AttachOptions {
        chip: Some("nRF52840".into()),
        ..AttachOptions::default()
    };
    let err = Target::attach(sim.clone(), &options).unwrap_err();
    assert!(err.to_string().contains("nRF52840"), "{err}");
    let options = AttachOptions {
        chip: Some("stm32f407vg".into()),
        ..AttachOptions::default()
    };
    let target = Target::attach(sim, &options).unwrap();
    assert_eq!(target.description().family.as_deref(), Some("stm32f4"));
}

#[test]
fn unknown_chips_are_generic_and_have_no_flash_driver() {
    let (_, target) = attach(SimChip::Generic);
    let d = target.description();
    assert_eq!(d.name, "Cortex-M4 (unknown chip)");
    assert!(chips::flash_driver(d).is_none());
}

#[test]
fn image_data_outside_flash_is_refused_before_anything_is_touched() {
    let (sim, mut target) = attach(SimChip::Stm32F4(Stm32F4Sim::stm32f407()));
    let err = program(
        &mut target,
        &[(0x2000_0000, &[1, 2, 3, 4])],
        ProgramOptions::default(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("outside flash"), "{err}");
    assert!(stm32(&sim).is_locked());
    assert!(!sim.lock().is_halted());
}

#[test]
fn stm32n6_is_found_from_targetid_with_its_core_behind_access_port_1() {
    let (sim, mut target) = attach(SimChip::Stm32N6);
    let d = target.description().clone();
    assert_eq!(d.name, "STM32N6");
    assert_eq!(d.family.as_deref(), Some("stm32n6"));
    assert_eq!(d.cores.len(), 1);
    assert_eq!(d.cores[0].access.ap, dseg_core::adi::ApAddress::V1(1));
    assert_eq!(d.cores[0].core_type, "Cortex-M55");
    assert_eq!(d.cores[0].breakpoints, 8);
    assert!(
        d.memory
            .iter()
            .any(|r| r.name == "AXISRAM2" && r.start == 0x3410_0000)
    );
    assert!(
        chips::flash_driver(&d).is_none(),
        "external flash needs a loader"
    );
    // Memory goes through the core's access port.
    target
        .memory()
        .unwrap()
        .write_u32(0x3418_0400, 0x1234_5678)
        .unwrap();
    assert_eq!(sim.lock().peek(0x3418_0400), 0x1234_5678);
}

#[test]
fn stm32n6_attaches_through_an_emulated_st_link() {
    use dseg_core::stlink::StLink;
    use dseg_core::stlink::sim::StLinkSim;
    let link = StLink::new(
        StLinkSim::new(SimTarget::with_chip(SimChip::Stm32N6)),
        Some("STLINK-V3".into()),
        None,
    )
    .unwrap();
    let options = AttachOptions {
        clock_hz: Some(8_000_000),
        ..AttachOptions::default()
    };
    let mut target = Target::attach(link, &options).unwrap();
    assert_eq!(target.description().name, "STM32N6");
    let words: Vec<u32> = (0..300).map(|i| 0xA5A5_0000 | i).collect();
    target
        .memory()
        .unwrap()
        .write_block_u32(0x3419_0000, &words)
        .unwrap();
    let mut back = vec![0; words.len()];
    target
        .memory()
        .unwrap()
        .read_block_u32(0x3419_0000, &mut back)
        .unwrap();
    assert_eq!(back, words);
    let mut core = target.core(0).unwrap();
    core.halt().unwrap();
    assert!(core.status().unwrap().halted);
    core.resume().unwrap();
    target.detach(false).unwrap();
}

#[test]
fn stm32n6_stays_open_for_the_next_debugger_after_a_detach() {
    let sim = SharedSim::new(SimTarget::with_chip(SimChip::Stm32N6));
    for _ in 0..3 {
        let mut target = Target::attach(sim.clone(), &AttachOptions::default()).unwrap();
        target.memory().unwrap().read_u32(0x3418_0400).unwrap();
        target.detach(false).unwrap();
        assert!(
            !sim.lock().debug_closed,
            "detaching powered the debug domain down"
        );
    }
}

#[test]
fn a_closed_stm32n6_says_how_to_open_it() {
    let sim = SharedSim::new(SimTarget::with_chip(SimChip::Stm32N6));
    sim.lock().debug_closed = true;
    let err = Target::attach(sim, &AttachOptions::default()).unwrap_err();
    assert!(matches!(err, dseg_core::Error::NoTarget(_)), "{err:?}");
    assert!(err.to_string().contains("power-cycle"), "{err}");
}

/// A J-Link, emulated down to its SWD cycles, in front of a simulated chip.
fn jlink(sim: &SharedSim) -> dseg_core::jlink::JLink<dseg_core::jlink::sim::JLinkSim<SharedSim>> {
    use dseg_core::jlink::JLink;
    use dseg_core::jlink::sim::JLinkSim;
    JLink::new(JLinkSim::new(sim.clone()), Some("J-Link".into()), None).unwrap()
}

#[test]
fn stm32f4_programs_through_an_emulated_j_link() {
    let sim = SharedSim::new(SimTarget::with_chip(SimChip::Stm32F4(
        Stm32F4Sim::stm32f407(),
    )));
    let options = AttachOptions {
        clock_hz: Some(4_000_000),
        ..AttachOptions::default()
    };
    let mut target = Target::attach(jlink(&sim), &options).unwrap();
    assert_eq!(target.description().family.as_deref(), Some("stm32f4"));
    let image = pattern(40_000, 3);
    let (outcome, _) = program(
        &mut target,
        &[(0x0800_0000, &image)],
        ProgramOptions::default(),
    )
    .unwrap();
    assert!(outcome.verified);
    let chip = stm32(&sim);
    assert_eq!(chip.flash.bytes(0x0800_0000, image.len()), image);
    let mut core = target.core(0).unwrap();
    core.halt().unwrap();
    assert!(core.status().unwrap().halted);
    core.resume().unwrap();
    target.detach(false).unwrap();
}

#[test]
fn rp2040_is_reached_over_multidrop_through_an_emulated_j_link() {
    let sim = SharedSim::new(SimTarget::with_chip(SimChip::Rp2040(Rp2040Sim::new())));
    let mut target = Target::attach(jlink(&sim), &AttachOptions::default()).unwrap();
    assert_eq!(target.description().name, "RP2040");
    assert_eq!(
        target.multidrop_target(),
        Some(chips::rp2040::TARGETSEL_CORE0)
    );
    let image = pattern(5_000, 6);
    let (outcome, _) = program(
        &mut target,
        &[(0x1000_0000, &image)],
        ProgramOptions::default(),
    )
    .unwrap();
    assert!(outcome.verified);
    let chip = rp2040(&sim);
    assert!(chip.misuse.is_empty(), "{:?}", chip.misuse);
    assert_eq!(chip.flash.bytes(0x1000_0000, image.len()), image);
}

#[test]
fn stm32n6_attaches_through_an_emulated_j_link() {
    let sim = SharedSim::new(SimTarget::with_chip(SimChip::Stm32N6));
    let mut target = Target::attach(jlink(&sim), &AttachOptions::default()).unwrap();
    assert_eq!(target.description().name, "STM32N6");
    let words: Vec<u32> = (0..300).map(|i| 0x5A5A_0000 | i).collect();
    target
        .memory()
        .unwrap()
        .write_block_u32(0x3419_0000, &words)
        .unwrap();
    let mut back = vec![0; words.len()];
    target
        .memory()
        .unwrap()
        .read_block_u32(0x3419_0000, &mut back)
        .unwrap();
    assert_eq!(back, words);
    target.detach(false).unwrap();
}
