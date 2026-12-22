//! Chips described by CMSIS-Packs, through the engine: a simulated STM32F407 that runs the
//! code it is given, opened by name with the pack in dseg-pack's test fixture, and flashed
//! with ST's own flash algorithm from that pack.

use std::path::{Path, PathBuf};
use std::time::Duration;

use dseg_engine::sim::{RunMode, SimChip, SimTarget, Stm32F4Sim};
use dseg_engine::{Engine, EngineConfig, Error, FlashImage, FlashOptions, SessionOptions};

fn engine() -> Engine {
    Engine::new(EngineConfig {
        usb: false,
        poll_interval: Duration::from_millis(2),
        ..Default::default()
    })
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../dseg-pack/tests/fixture/Keil.STM32F4xx_DFP")
}

fn stm32f407() -> SimTarget {
    let mut sim = SimTarget::with_chip(SimChip::Stm32F4(Stm32F4Sim::stm32f407()));
    sim.run_mode = RunMode::Execute;
    sim
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 13 + i / 512) as u8).collect()
}

#[tokio::test]
async fn a_chip_named_from_a_pack_is_flashed_with_the_vendors_algorithm() {
    let engine = engine();
    let sim = engine.add_simulator(stm32f407());
    let session = engine
        .open(
            &sim.id,
            SessionOptions {
                chip: Some("STM32F407VG".into()),
                packs: vec![fixture()],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let target = session.target();
    assert_eq!(target.chip, "STM32F407VG");
    assert_eq!(target.family, None);
    assert_eq!(target.vendor.as_deref(), Some("STMicroelectronics"));
    assert_eq!(
        target.source.as_deref(),
        Some("CMSIS-Pack Keil.STM32F4xx_DFP 3.1.2-dev")
    );

    let data = pattern(40_000);
    let report = session
        .flash(
            FlashImage::from_bin(0x0800_0000, data.clone()),
            FlashOptions::default(),
            None,
        )
        .await
        .unwrap();
    assert!(report.verified);
    // The algorithm programs whole 1 KiB pages: the last is padded with the erased value.
    assert_eq!(report.bytes_programmed, 40 * 1024);

    let sim = sim.sim.lock();
    // The algorithm's own code did the work: the interpreter ran its entry points.
    assert!(!sim.calls.is_empty());
    match sim.chip() {
        SimChip::Stm32F4(chip) => {
            assert_eq!(chip.flash.bytes(0x0800_0000, data.len()), data);
            assert!(
                chip.flash
                    .bytes(0x0800_0000 + data.len() as u32, 40 * 1024 - data.len())
                    .iter()
                    .all(|&b| b == 0xFF)
            );
            assert!(chip.is_locked());
        }
        other => panic!("not an STM32F4: {other:?}"),
    }
}

#[tokio::test]
async fn a_chip_no_pack_describes_is_refused_with_advice() {
    let engine = engine();
    let sim = engine.add_simulator(stm32f407());
    let result = engine
        .open(
            &sim.id,
            SessionOptions {
                chip: Some("NOSUCHCHIP42".into()),
                packs: vec![fixture()],
                ..Default::default()
            },
        )
        .await;
    let Err(err) = result else {
        panic!("no pack describes the chip, yet it opened");
    };
    let Error::Unsupported(message) = err else {
        panic!("unexpected error: {err}");
    };
    assert!(
        message.contains("not one of the built-in families (STM32F4, STM32N6, nRF52, RP2040)"),
        "{message}"
    );
    assert!(message.contains("cpackget"), "{message}");
}

#[tokio::test]
async fn built_in_families_need_no_pack() {
    let engine = engine();
    let sim = engine.add_simulator(stm32f407());
    let session = engine
        .open(
            &sim.id,
            SessionOptions {
                chip: Some("STM32F407VG".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(session.target().family.as_deref(), Some("stm32f4"));
    assert_eq!(session.target().source, None);
}

/// A pack in a new temporary directory that describes `name` as the STM32F407VG with its
/// 1 MiB flash algorithm, so that the simulated STM32F407 can stand in for a chip of that
/// name. The caller removes the directory.
fn pack_naming(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "dseg-engine-test-pack-{}-{name}",
        std::process::id()
    ));
    let flash = dir.join("CMSIS/Flash");
    std::fs::create_dir_all(&flash).unwrap();
    std::fs::copy(
        fixture().join("CMSIS/Flash/STM32F4xx_1024.FLM"),
        flash.join("STM32F4xx_1024.FLM"),
    )
    .unwrap();
    let pdsc = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<package schemaVersion="1.7.36">
  <vendor>Test</vendor>
  <name>Renamed_DFP</name>
  <description>The STM32F407VG under another name</description>
  <releases><release version="1.0.0">Test</release></releases>
  <devices>
    <family Dfamily="Test" Dvendor="STMicroelectronics:13">
      <processor Dcore="Cortex-M4" Dendian="Little-endian"/>
      <device Dname="{name}">
        <memory name="Flash" access="rx" start="0x08000000" size="0x00100000" default="1" startup="1"/>
        <memory name="SRAM1" access="rwx" start="0x20000000" size="0x00020000" default="1"/>
        <algorithm name="CMSIS/Flash/STM32F4xx_1024.FLM" start="0x08000000" size="0x00100000" default="1"/>
      </device>
    </family>
  </devices>
</package>
"#
    );
    std::fs::write(dir.join("Test.Renamed_DFP.pdsc"), pdsc).unwrap();
    dir
}

/// A reset of an STM32N6 closes its debug access, and the engine's reset of one restarts
/// a program in RAM instead, which fails when there is none. A pack's flash algorithm for
/// such a chip (the way its external flash is programmed) runs after a halt instead, and
/// the chip is left halted afterwards rather than reset.
#[tokio::test]
async fn a_chip_that_a_reset_locks_out_is_flashed_without_a_reset() {
    let engine = engine();
    let sim = engine.add_simulator(stm32f407());
    let pack = pack_naming("STM32N657X0");
    let session = engine
        .open(
            &sim.id,
            SessionOptions {
                chip: Some("STM32N657X0".into()),
                packs: vec![pack.clone()],
                ..Default::default()
            },
        )
        .await;
    let _ = std::fs::remove_dir_all(&pack);
    let session = session.unwrap();
    assert_eq!(session.target().chip, "STM32N657X0");
    assert_eq!(session.target().family, None);
    let resets_before = sim.sim.lock().resets;

    let data = pattern(4096);
    let report = session
        .flash(
            FlashImage::from_bin(0x0800_0000, data.clone()),
            FlashOptions::default(),
            None,
        )
        .await
        .unwrap();
    assert!(report.verified);
    assert!(report.reset_skipped);

    let sim = sim.sim.lock();
    assert_eq!(sim.resets, resets_before, "the chip was reset");
    assert!(sim.is_halted());
    match sim.chip() {
        SimChip::Stm32F4(chip) => assert_eq!(chip.flash.bytes(0x0800_0000, data.len()), data),
        other => panic!("not an STM32F4: {other:?}"),
    }
}
