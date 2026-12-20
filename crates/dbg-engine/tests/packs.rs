//! Chips described by CMSIS-Packs, through the engine: a simulated STM32F407 that runs the
//! code it is given, opened by name with the pack in dbg-pack's test fixture, and flashed
//! with ST's own flash algorithm from that pack.

use std::path::{Path, PathBuf};
use std::time::Duration;

use dbg_engine::sim::{RunMode, SimChip, SimTarget, Stm32F4Sim};
use dbg_engine::{Engine, EngineConfig, Error, FlashImage, FlashOptions, SessionOptions};

fn engine() -> Engine {
    Engine::new(EngineConfig {
        usb: false,
        poll_interval: Duration::from_millis(2),
        ..Default::default()
    })
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../dbg-pack/tests/fixture/Keil.STM32F4xx_DFP")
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
