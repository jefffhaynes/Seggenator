//! Flash programming through the engine, against the simulated chips.

use std::time::Duration;

use dbg_engine::sim::{Nrf52Sim, Rp2040Sim, SimChip, SimTarget, Stm32F4Sim};
use dbg_engine::{
    CoreId, Engine, EngineConfig, Error, FlashImage, FlashOptions, FlashPhase, HaltReason,
    ResetKind, RunState, Session, SessionOptions, Simulator,
};

fn engine() -> Engine {
    Engine::new(EngineConfig {
        usb: false,
        poll_interval: Duration::from_millis(2),
        ..Default::default()
    })
}

async fn open(engine: &Engine, chip: SimChip) -> (Simulator, Session) {
    let sim = engine.add_simulator(SimTarget::with_chip(chip));
    let session = engine
        .open(&sim.id, SessionOptions::default())
        .await
        .unwrap();
    (sim, session)
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7 + i / 256) as u8).collect()
}

#[tokio::test]
async fn stm32f4_flashes_with_progress_and_resets() {
    let engine = engine();
    let (sim, session) = open(&engine, SimChip::Stm32F4(Stm32F4Sim::stm32f407())).await;
    assert_eq!(session.target().chip, "STM32F405/407/415/417");
    assert_eq!(session.target().family.as_deref(), Some("stm32f4"));

    let data = pattern(50_000);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let report = session
        .flash(
            FlashImage::from_bin(0x0800_0000, data.clone()),
            FlashOptions::default(),
            Some(tx),
        )
        .await
        .unwrap();
    assert!(report.verified);
    assert_eq!(report.bytes_programmed, 50_000);

    let mut updates = Vec::new();
    while let Ok(update) = rx.try_recv() {
        updates.push(update);
    }
    let program_done = updates
        .iter()
        .any(|u| u.phase == FlashPhase::Program && u.done == u.total && u.total == 50_000);
    assert!(program_done, "{updates:?}");
    assert_eq!(updates.last().unwrap().phase, FlashPhase::Verify);

    match sim.sim.lock().chip() {
        SimChip::Stm32F4(chip) => {
            assert_eq!(chip.flash.bytes(0x0800_0000, data.len()), data);
            assert!(chip.is_locked());
        }
        _ => unreachable!(),
    }
    assert_eq!(sim.sim.lock().resets, 1);
    assert_eq!(session.state().cores[0].run, RunState::Running);
}

#[tokio::test]
async fn flashing_an_unchanged_image_again_skips_and_still_verifies() {
    let engine = engine();
    let (_sim, session) = open(&engine, SimChip::Stm32F4(Stm32F4Sim::stm32f407())).await;
    let image = || FlashImage::from_bin(0x0800_0000, pattern(20_000));
    session
        .flash(image(), FlashOptions::default(), None)
        .await
        .unwrap();
    let again = session
        .flash(image(), FlashOptions::default(), None)
        .await
        .unwrap();
    assert_eq!(again.bytes_programmed, 0);
    assert!(again.sectors_skipped > 0);
    assert!(again.verified, "skipped sectors matched when compared");
}

#[tokio::test]
async fn flashing_without_reset_leaves_the_core_halted() {
    let engine = engine();
    let (sim, session) = open(&engine, SimChip::Rp2040(Rp2040Sim::new())).await;
    assert_eq!(session.target().chip, "RP2040");
    let options = FlashOptions {
        reset_after: None,
        ..FlashOptions::default()
    };
    let data = pattern(4096 + 100);
    session
        .flash(
            FlashImage::from_bin(0x1000_0000, data.clone()),
            options,
            None,
        )
        .await
        .unwrap();
    let core = &session.state().cores[0];
    assert_eq!(core.run, RunState::Halted);
    assert_eq!(core.halt_reason, Some(HaltReason::Request));
    match sim.sim.lock().chip() {
        SimChip::Rp2040(chip) => {
            assert!(chip.misuse.is_empty(), "{:?}", chip.misuse);
            assert_eq!(chip.flash.bytes(0x1000_0000, data.len()), data);
        }
        _ => unreachable!(),
    }
    // The flash can be read through the session afterwards.
    let read = session.read_memory(0x1000_0000, 64).await.unwrap();
    assert_eq!(read, data[..64]);
}

#[tokio::test]
async fn guarded_ranges_in_an_image_need_confirmation() {
    let engine = engine();
    let (sim, session) = open(&engine, SimChip::Nrf52(Nrf52Sim::nrf52840())).await;
    let approtect = session
        .target()
        .guarded
        .iter()
        .find(|g| g.start == 0x1000_1208)
        .cloned()
        .unwrap();
    let image = FlashImage::from_bin(0x1000_1208, 0xFFFF_FF5Au32.to_le_bytes().to_vec());

    let err = session
        .flash(image.clone(), FlashOptions::default(), None)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::Guarded { range } if *range == approtect),
        "{err}"
    );
    match sim.sim.lock().chip() {
        SimChip::Nrf52(chip) => assert!(chip.uicr.erases.is_empty()),
        _ => unreachable!(),
    }

    let options = FlashOptions {
        allow_guarded: vec![approtect],
        ..FlashOptions::default()
    };
    session.flash(image, options, None).await.unwrap();
    match sim.sim.lock().chip() {
        SimChip::Nrf52(chip) => {
            assert_eq!(chip.uicr.bytes(0x1000_1208, 4), [0x5A, 0xFF, 0xFF, 0xFF]);
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn chips_without_a_driver_say_so() {
    let engine = engine();
    let sim = engine.add_simulator(SimTarget::free_running());
    let session = engine
        .open(&sim.id, SessionOptions::default())
        .await
        .unwrap();
    let err = session
        .flash(
            FlashImage::from_bin(0, vec![1, 2, 3, 4]),
            FlashOptions::default(),
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err}");
    assert_eq!(err.code(), "unsupported");
}

#[tokio::test]
async fn flash_errors_carry_the_flash_code() {
    let engine = engine();
    let (_, session) = open(&engine, SimChip::Stm32F4(Stm32F4Sim::stm32f407())).await;
    let err = session
        .flash(
            FlashImage::from_bin(0x2000_0000, vec![0; 16]),
            FlashOptions::default(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "flash", "{err}");
    assert!(err.to_string().contains("outside flash"), "{err}");
    // The session is still usable.
    session.halt(CoreId(0)).await.unwrap();
    session.reset(ResetKind::Run).await.unwrap();
}
