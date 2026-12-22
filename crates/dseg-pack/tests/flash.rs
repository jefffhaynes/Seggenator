//! A chip described only by its CMSIS-Pack, programmed with the vendor's own flash
//! algorithm: the fixture pack's STM32F407VG and ST's `STM32F4xx_1024.FLM`, run by the
//! simulator's ARMv6-M interpreter against its model of the STM32F4 flash controller.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dseg_core::chips::{self, ChipDefinition};
use dseg_core::flash::{self, Outcome, ProgramOptions};
use dseg_core::sim::{RunMode, SharedSim, SimChip, SimTarget, Stm32F4Sim};
use dseg_core::target::{AttachOptions, MemoryKind, Target};
use dseg_pack::Library;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture/Keil.STM32F4xx_DFP")
}

fn definition(name: &str) -> ChipDefinition {
    let mut library = Library::new();
    library.add(fixture());
    library.find(name).unwrap()
}

/// A simulated STM32F407 that runs the code it is given, attached with the pack's
/// description of `name`.
fn attach(name: &str) -> (SharedSim, Target<SharedSim>) {
    let mut sim = SimTarget::with_chip(SimChip::Stm32F4(Stm32F4Sim::stm32f407()));
    sim.run_mode = RunMode::Execute;
    let sim = SharedSim::new(sim);
    let options = AttachOptions {
        chip: Some(name.into()),
        definition: Some(Arc::new(definition(name))),
        ..AttachOptions::default()
    };
    let target = Target::attach(sim.clone(), &options).unwrap();
    (sim, target)
}

fn program(
    target: &mut Target<SharedSim>,
    image: &[(u32, &[u8])],
    options: ProgramOptions,
) -> dseg_core::Result<Outcome> {
    let description = target.description().clone();
    let mut driver = chips::flash_driver(&description).expect("a flash driver");
    let mut mem = target.memory()?;
    flash::program(
        &mut mem,
        driver.as_mut(),
        &description.memory,
        image,
        &options,
        &mut |_| {},
    )
}

fn stm32(sim: &SharedSim) -> Stm32F4Sim {
    match sim.lock().chip() {
        SimChip::Stm32F4(chip) => chip.clone(),
        other => panic!("not an STM32F4: {other:?}"),
    }
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(29).wrapping_add(seed))
        .collect()
}

#[test]
fn the_pack_describes_the_chip() {
    let d = definition("STM32F407VGT6");
    assert_eq!(d.name, "STM32F407VGTx");
    assert_eq!(d.vendor.as_deref(), Some("STMicroelectronics"));
    assert_eq!(d.core.as_deref(), Some("Cortex-M4"));
    assert_eq!(d.source, "CMSIS-Pack Keil.STM32F4xx_DFP 3.1.2-dev");
    let flash: Vec<(u64, u64, Option<u32>)> = d
        .memory
        .iter()
        .filter(|r| r.kind == MemoryKind::Flash)
        .map(|r| (r.start, r.size, r.erase_size))
        .collect();
    assert_eq!(
        flash,
        [
            (0x0800_0000, 0x1_0000, Some(0x4000)),
            (0x0801_0000, 0x1_0000, Some(0x1_0000)),
            (0x0802_0000, 0xE_0000, Some(0x2_0000)),
        ]
    );
    let ram: Vec<(&str, u64)> = d
        .memory
        .iter()
        .filter(|r| r.kind == MemoryKind::Ram)
        .map(|r| (r.name.as_str(), r.start))
        .collect();
    assert_eq!(ram, [("SRAM2", 0x1000_0000), ("SRAM1", 0x2000_0000)]);
    let algorithm = &d.flash_algorithms[0];
    assert_eq!(algorithm.algorithm.name, "STM32F4xx 1MB Flash");
    assert_eq!(algorithm.algorithm.page_size, 0x400);
    assert_eq!(
        (algorithm.ram_start, algorithm.ram_size),
        (0x2000_0000, 0x2_0000)
    );
    let guarded: Vec<u64> = d.guarded.iter().map(|g| g.start).collect();
    assert_eq!(guarded, [0x1FFF_C000, 0x1FFF_7800]);
}

#[test]
fn the_vendor_algorithm_programs_only_touched_sectors_and_relocks() {
    let (sim, mut target) = attach("STM32F407VG");
    assert_eq!(target.description().name, "STM32F407VG");
    assert_eq!(
        target.description().source.as_deref(),
        Some("CMSIS-Pack Keil.STM32F4xx_DFP 3.1.2-dev")
    );
    // Something outside the image that must survive.
    let mut chip = stm32(&sim);
    chip.flash
        .load(0x0800_4000 + 0x3000, &[0x11, 0x22, 0x33, 0x44]);
    if let SimChip::Stm32F4(c) = sim.lock().chip_mut() {
        *c = chip;
    }

    let image = pattern(20 * 1024, 3);
    let outcome = program(
        &mut target,
        &[(0x0800_0000, &image)],
        ProgramOptions::default(),
    )
    .unwrap();
    assert_eq!(outcome.sectors_erased, 1, "only the sector that held data");
    assert!(outcome.verified);

    let chip = stm32(&sim);
    assert_eq!(chip.flash.bytes(0x0800_0000, image.len()), image);
    assert_eq!(chip.flash.bytes(0x0800_7000, 4), [0x11, 0x22, 0x33, 0x44]);
    assert_eq!(chip.flash.erases, [(0x0800_4000, 0x4000)]);
    assert!(chip.is_locked(), "UnInit locks the controller again");

    // The algorithm ran on the target: Init, EraseSector, Init, ProgramPage...
    let calls = sim.lock().calls.clone();
    let code = calls[0].regs[15];
    assert!(
        calls.iter().all(|c| c.regs[9] == calls[0].regs[9]),
        "R9 is the static base"
    );
    assert!(calls.len() > 20, "{} calls", calls.len());
    assert!(code >= 0x2000_0008);

    // Programming the same image again touches nothing.
    let again = program(
        &mut target,
        &[(0x0800_0000, &image)],
        ProgramOptions::default(),
    )
    .unwrap();
    assert_eq!(again.sectors_skipped, 2);
    assert_eq!(again.bytes_programmed, 0);
}

#[test]
fn a_whole_chip_erase_uses_erase_chip() {
    let (sim, mut target) = attach("STM32F407VG");
    let image = pattern(4096, 9);
    let options = ProgramOptions {
        erase_all: true,
        ..ProgramOptions::default()
    };
    program(&mut target, &[(0x0810_0000 - 4096, &image)], options).unwrap();
    let chip = stm32(&sim);
    assert_eq!(chip.flash.erases, [(0x0800_0000, 0x10_0000)]);
    assert_eq!(chip.flash.bytes(0x0810_0000 - 4096, 4096), image);
}

#[test]
fn the_wrong_core_is_refused() {
    let mut definition = definition("STM32F407VG");
    definition.core = Some("Cortex-M33".into());
    let sim = SimTarget::with_chip(SimChip::Stm32F4(Stm32F4Sim::stm32f407()));
    let options = AttachOptions {
        definition: Some(Arc::new(definition)),
        ..AttachOptions::default()
    };
    let err = Target::attach(sim, &options).unwrap_err();
    assert!(err.to_string().contains("answers as a Cortex-M4"), "{err}");
}

#[test]
fn a_missing_algorithm_is_reported() {
    let mut library = Library::new();
    library.add(fixture());
    let err = library.find("STM32F407VE").unwrap_err().to_string();
    assert!(err.contains("STM32F4xx_512.FLM is missing"), "{err}");
}

#[test]
fn a_name_matching_several_devices_is_ambiguous() {
    let mut library = Library::new();
    library.add(fixture());
    let err = library.find("STM32F407V").unwrap_err().to_string();
    assert!(
        err.contains("STM32F407VE") && err.contains("STM32F407VG"),
        "{err}"
    );
    let found = library.search("f407v", 10);
    let names: Vec<&str> = found.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "STM32F407VE",
            "STM32F407VETx",
            "STM32F407VG",
            "STM32F407VGTx"
        ]
    );
    assert_eq!(found[2].flash, 0x10_0000);
}
