//! Flash programming through the engine, against the simulated chips.

use std::time::Duration;

use dseg_engine::sim::{Nrf52Sim, Rp2040Sim, SimChip, SimTarget, Stm32F4Sim};
use dseg_engine::{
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
    // One reset before flashing, one after.
    assert_eq!(sim.sim.lock().resets, 2);
    assert_eq!(session.state().cores[0].run, RunState::Running);
}

#[tokio::test]
async fn flashing_starts_from_a_reset_with_the_watchdogs_frozen() {
    let engine = engine();
    let (sim, session) = open(&engine, SimChip::Stm32F4(Stm32F4Sim::stm32f407())).await;
    assert_eq!(sim.sim.lock().resets, 0);
    let options = FlashOptions {
        reset_after: None,
        ..FlashOptions::default()
    };
    session
        .flash(
            FlashImage::from_bin(0x0800_0000, pattern(1000)),
            options,
            None,
        )
        .await
        .unwrap();
    let mut sim = sim.sim.lock();
    assert_eq!(sim.resets, 1, "the chip is reset before anything is erased");
    // DBGMCU_APB1_FZ: DBG_WWDG_STOP and DBG_IWDG_STOP.
    let frozen = (1 << 11) | (1 << 12);
    assert_eq!(sim.bus_read(0xE004_2008) & frozen, frozen);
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

/// A system reset of the RP2040 resets only its cores: DMA channels and the watchdog the
/// firmware started keep running. The driver stops them before calling the boot ROM.
#[tokio::test]
async fn rp2040_flashing_stops_dma_and_the_watchdog_first() {
    let engine = engine();
    let mut chip = Rp2040Sim::new();
    // ENABLE and PAUSE_DBG0, with some time left.
    chip.watchdog_ctrl = (1 << 30) | (1 << 25) | 0x1000;
    // Channel 3 is transferring; channel 7 is enabled and waiting for its trigger.
    chip.dma_ctrl[3] = 1 | (1 << 24);
    chip.dma_ctrl[7] = 1;
    let (sim, session) = open(&engine, SimChip::Rp2040(chip)).await;
    let data = pattern(8192);
    session
        .flash(
            FlashImage::from_bin(0x1000_0000, data.clone()),
            FlashOptions::default(),
            None,
        )
        .await
        .unwrap();
    match sim.sim.lock().chip() {
        SimChip::Rp2040(chip) => {
            assert!(chip.misuse.is_empty(), "{:?}", chip.misuse);
            assert_eq!(chip.watchdog_ctrl & (1 << 30), 0, "the watchdog is off");
            assert_eq!(
                chip.watchdog_ctrl & (1 << 25),
                1 << 25,
                "other bits are kept"
            );
            assert!(chip.dma_ctrl.iter().all(|&c| c & (1 | (1 << 24)) == 0));
            assert_eq!(chip.flash.bytes(0x1000_0000, data.len()), data);
        }
        _ => unreachable!(),
    }
}

/// The nRF52 watchdog cannot be stopped once started, and survives the soft reset before
/// flashing. Started by the firmware to keep counting while the CPU is halted, with a
/// 500 ms timeout, it would run out several times while 16 pages are erased (85 ms each)
/// and programmed; the driver keeps reloading it instead.
#[tokio::test]
async fn nrf52_flashing_keeps_a_running_watchdog_reloaded() {
    let engine = engine();
    let mut chip = Nrf52Sim::nrf52840();
    // CRV for 500 ms, RR0 and RR1 enabled, CONFIG.HALT and CONFIG.SLEEP set to run.
    chip.wdt.start(16_383, 0b11, (1 << 3) | 1);
    let (sim, session) = open(&engine, SimChip::Nrf52(chip)).await;
    let image = |seed: usize| {
        let data: Vec<u8> = (0..64 * 1024).map(|i| (i * 7 + seed) as u8).collect();
        FlashImage::from_bin(0, data)
    };
    session
        .flash(image(1), FlashOptions::default(), None)
        .await
        .unwrap();
    // The second image differs everywhere, so every page is erased first.
    let report = session
        .flash(image(2), FlashOptions::default(), None)
        .await
        .unwrap();
    assert_eq!(report.sectors_erased, 16);
    match sim.sim.lock().chip() {
        SimChip::Nrf52(chip) => {
            assert_eq!(chip.wdt.timeouts, 0, "the watchdog ran out");
            assert!(chip.wdt.reloads > 16);
        }
        _ => unreachable!(),
    }
}

/// A watchdog timeout too short to keep reloaded between two flash operations is
/// refused before anything is erased, with advice.
#[tokio::test]
async fn nrf52_flashing_refuses_a_watchdog_too_quick_to_feed() {
    let engine = engine();
    let mut chip = Nrf52Sim::nrf52840();
    // CRV for 100 ms.
    chip.wdt.start(3_276, 0b1, 0);
    let (sim, session) = open(&engine, SimChip::Nrf52(chip)).await;
    let err = session
        .flash(
            FlashImage::from_bin(0, pattern(4096)),
            FlashOptions::default(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "flash", "{err}");
    assert!(err.to_string().contains("100 ms"), "{err}");
    assert!(err.to_string().contains("power-cycle"), "{err}");
    match sim.sim.lock().chip() {
        SimChip::Nrf52(chip) => {
            assert!(chip.flash.erases.is_empty());
            assert_eq!(chip.flash.words_programmed, 0);
        }
        _ => unreachable!(),
    }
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

/// A RAM image for the STM32N6 the way ST lays one out: a vector table at 0x3418_0400 in
/// AXISRAM2 (initial stack 0x341F_FD00, reset handler at 0x3418_0408 in Thumb state),
/// then code.
fn n6_ram_image() -> FlashImage {
    let mut data = Vec::new();
    data.extend_from_slice(&0x341F_FD00u32.to_le_bytes());
    data.extend_from_slice(&0x3418_0409u32.to_le_bytes());
    data.extend(pattern(1000));
    FlashImage::from_bin(0x3418_0400, data)
}

#[tokio::test]
async fn ram_images_load_and_start_on_chips_without_flash() {
    let engine = engine();
    let (sim, session) = open(&engine, SimChip::Stm32N6).await;
    assert_eq!(session.target().chip, "STM32N6");
    let resets_before = sim.sim.lock().resets;
    let report = session
        .flash(
            n6_ram_image(),
            FlashOptions {
                reset_after: Some(ResetKind::Halt),
                ..FlashOptions::default()
            },
            None,
        )
        .await
        .unwrap();
    assert!(report.in_ram && report.verified);
    assert_eq!(report.entry, Some(0x3418_0408));
    assert_eq!(report.bytes_programmed, 1008);
    {
        let sim = sim.sim.lock();
        assert_eq!(sim.peek(0xE000_ED08), 0x3418_0400, "VTOR");
        assert_eq!(sim.core_register(15), 0x3418_0408, "PC");
        assert_eq!(sim.core_register(17), 0x341F_FD00, "MSP");
        assert_eq!(sim.core_register(16), 1 << 24, "xPSR");
        assert!(sim.is_halted());
        assert_eq!(sim.resets, resets_before, "a reset would lose the image");
    }

    // Run starts it.
    session
        .flash(n6_ram_image(), FlashOptions::default(), None)
        .await
        .unwrap();
    assert!(!sim.sim.lock().is_halted());
}

#[tokio::test]
async fn ram_images_need_a_vector_table_and_flash_images_a_driver() {
    let engine = engine();
    let (_sim, session) = open(&engine, SimChip::Stm32N6).await;
    // A reset vector outside the image.
    let mut data = 0x341F_FD00u32.to_le_bytes().to_vec();
    data.extend_from_slice(&0x0800_0001u32.to_le_bytes());
    let err = session
        .flash(
            FlashImage::from_bin(0x3418_0400, data),
            FlashOptions::default(),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("vector table"), "{err}");
    // External flash needs a loader.
    let err = session
        .flash(
            FlashImage::from_bin(0x7000_0000, vec![0; 16]),
            FlashOptions::default(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "unsupported", "{err}");
}

/// A reset of an STM32N6 would close its debug access until a power cycle, and would halt
/// in the boot ROM rather than in the program in RAM. The engine starts the program again
/// from its vector table instead, and refuses to hold the chip in reset.
#[tokio::test]
async fn resets_restart_the_ram_program_on_the_stm32n6() {
    let engine = engine();
    let (sim, session) = open(&engine, SimChip::Stm32N6).await;

    // Nothing to start yet: VTOR is 0, outside RAM.
    let err = session.reset(ResetKind::Halt).await.unwrap_err();
    assert_eq!(err.code(), "unsupported", "{err}");
    assert!(err.to_string().contains("Load a program into RAM"), "{err}");
    assert!(err.to_string().contains("power-cycled"), "{err}");
    assert!(!sim.sim.lock().debug_closed);

    session
        .flash(n6_ram_image(), FlashOptions::default(), None)
        .await
        .unwrap();
    {
        // The program ran a while: moved its stack, turned SysTick on, and left VTOR
        // pointing somewhere else.
        let mut sim = sim.sim.lock();
        sim.poke(0xE000_E010, 0x7);
        sim.poke(0xE000_ED08, 0x1800_0000);
    }
    let resets_before = sim.sim.lock().resets;

    let report = session.reset_from(ResetKind::Halt, None).await.unwrap();
    assert_eq!(report.restarted_from, Some(0x3418_0400));
    assert_eq!(report.state.cores[0].run, RunState::Halted);
    assert_eq!(
        report.state.cores[0].halt_reason,
        Some(HaltReason::ResetCatch)
    );
    {
        let sim = sim.sim.lock();
        assert_eq!(sim.resets, resets_before, "the chip was reset");
        assert!(!sim.debug_closed);
        assert_eq!(sim.peek(0xE000_ED08), 0x3418_0400, "VTOR");
        assert_eq!(sim.peek(0xE000_E010), 0, "SysTick");
        assert_eq!(sim.core_register(15), 0x3418_0408, "PC");
        assert_eq!(sim.core_register(17), 0x341F_FD00, "MSP");
        assert!(sim.is_halted());
    }

    // A table given explicitly wins over VTOR; one that holds no table is passed over.
    let mut other = 0x341F_0000u32.to_le_bytes().to_vec();
    other.extend_from_slice(&0x3410_0011u32.to_le_bytes());
    sim.sim.lock().poke_bytes(0x3410_0000, &other);
    let report = session
        .reset_from(ResetKind::Halt, Some(0x3410_0000))
        .await
        .unwrap();
    assert_eq!(report.restarted_from, Some(0x3410_0000));
    assert_eq!(sim.sim.lock().core_register(15), 0x3410_0010);
    let report = session
        .reset_from(ResetKind::Run, Some(0x3412_0000))
        .await
        .unwrap();
    assert_eq!(report.restarted_from, Some(0x3410_0000), "VTOR's table");
    assert!(!sim.sim.lock().is_halted());

    let err = session.reset(ResetKind::Hold).await.unwrap_err();
    assert_eq!(err.code(), "unsupported", "{err}");
    let sim = sim.sim.lock();
    assert_eq!(sim.resets, resets_before);
    assert!(!sim.reset_asserted());
}

#[tokio::test]
async fn the_stm32n6_is_not_attached_under_reset() {
    let engine = engine();
    let sim = engine.add_simulator(SimTarget::with_chip(SimChip::Stm32N6));
    let err = engine
        .open(
            &sim.id,
            SessionOptions {
                chip: Some("STM32N657X0".into()),
                connect_under_reset: true,
                ..SessionOptions::default()
            },
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("power-cycled"), "{err}");
    let sim = sim.sim.lock();
    assert_eq!(sim.resets, 0);
    assert!(!sim.reset_asserted() && !sim.debug_closed);
}
