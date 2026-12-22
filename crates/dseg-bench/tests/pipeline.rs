//! The whole bench pipeline against simulated chips: the engine and a reference that
//! reads the simulator directly take turns, the run is recorded, and every recording
//! replays.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use dseg_bench::script::{self, Attach, Expectations};
use dseg_bench::{BenchOptions, Reference};
use dseg_engine::sim::{Nrf52Sim, Rp2040Sim, SharedSim, SimChip, SimTarget, Stm32F4Sim};
use dseg_engine::{Engine, EngineConfig, FlashImage, Recording};

/// A reference debugger that reads the simulated chip directly and programs it the way a
/// factory programmer would.
struct SimReference(SharedSim);

impl Reference for SimReference {
    fn name(&self) -> String {
        "simulator".into()
    }

    fn read(&mut self, address: u64, len: usize) -> Result<Vec<u8>, String> {
        let mut sim = self.0.lock();
        Ok((0..len as u32)
            .step_by(4)
            .flat_map(|i| sim.bus_read(address as u32 + i).to_le_bytes())
            .collect())
    }

    fn flash(&mut self, image: &Path) -> Result<(), String> {
        let bytes = std::fs::read(image).map_err(|e| e.to_string())?;
        let image = FlashImage::from_bytes(&bytes).map_err(|e| e.to_string())?;
        let mut sim = self.0.lock();
        for segment in &image.segments {
            let address = segment.address as u32;
            let flash = match sim.chip_mut() {
                SimChip::Stm32F4(chip) => &mut chip.flash,
                SimChip::Nrf52(chip) => &mut chip.flash,
                SimChip::Rp2040(chip) => &mut chip.flash,
                SimChip::Generic | SimChip::Stm32N6 => return Err("no flash".into()),
            };
            flash.erase(address, segment.data.len() as u32);
            flash.load(address, &segment.data);
        }
        Ok(())
    }
}

/// An Intel HEX file holding `data` at `address`.
fn ihex(address: u32, data: &[u8]) -> String {
    fn record(kind: u8, offset: u16, data: &[u8]) -> String {
        let mut bytes = vec![data.len() as u8, (offset >> 8) as u8, offset as u8, kind];
        bytes.extend_from_slice(data);
        let sum = bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b));
        bytes.push(sum.wrapping_neg());
        let hex: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
        format!(":{hex}\n")
    }
    let mut out = String::new();
    let mut upper = None;
    for (i, chunk) in data.chunks(16).enumerate() {
        let at = address + 16 * i as u32;
        if upper != Some(at >> 16) {
            upper = Some(at >> 16);
            out.push_str(&record(4, 0, &((at >> 16) as u16).to_be_bytes()));
        }
        out.push_str(&record(0, at as u16, chunk));
    }
    out.push_str(&record(1, 0, &[]));
    out
}

fn scratch(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("dseg-bench-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn bench(name: &str, chip: SimChip, flash_at: u32) {
    let dir = scratch(name);
    let image_path = dir.join("fw.hex");
    let data: Vec<u8> = (0..3000u32).map(|i| (i * 13 + 5) as u8).collect();
    std::fs::write(&image_path, ihex(flash_at, &data)).unwrap();

    let engine = Engine::new(EngineConfig {
        usb: false,
        ..EngineConfig::default()
    });
    let sim = engine.add_simulator(SimTarget::with_chip(chip));
    let mut reference = SimReference(sim.sim.clone());
    let options = BenchOptions {
        probe: sim.id.clone(),
        attach: Attach {
            catch_faults: true,
            ..Attach::default()
        },
        image: Some(image_path),
        record: Some(dir.clone()),
        notes: vec!["simulated".into()],
    };
    let report = dseg_bench::run(&engine, &mut reference, &options)
        .await
        .unwrap();
    assert!(report.all_agree(), "{}", report.to_markdown());
    assert!(report.checks.len() >= 5, "{}", report.to_markdown());
    assert_eq!(report.recordings.len(), 3);

    for recording in &report.recordings {
        let expectations: Expectations = serde_json::from_str(
            &std::fs::read_to_string(recording.with_extension("json")).unwrap(),
        )
        .unwrap();
        let replayed = script::replay(Recording::load(recording).unwrap(), &expectations).await;
        assert_eq!(replayed, Ok(()), "{}", recording.display());
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn stm32f4_bench_agrees_and_replays() {
    bench(
        "stm32f4",
        SimChip::Stm32F4(Stm32F4Sim::stm32f407()),
        0x0800_0000,
    )
    .await;
}

#[tokio::test]
async fn nrf52_bench_agrees_and_replays() {
    bench("nrf52", SimChip::Nrf52(Nrf52Sim::nrf52840()), 0x0000_1000).await;
}

#[tokio::test]
async fn rp2040_bench_agrees_and_replays() {
    bench("rp2040", SimChip::Rp2040(Rp2040Sim::new()), 0x1000_0000).await;
}

#[tokio::test]
async fn a_replay_that_gives_other_results_fails() {
    let dir = scratch("mismatch");
    let engine = Engine::new(EngineConfig {
        usb: false,
        ..EngineConfig::default()
    });
    let sim = engine.add_simulator(SimTarget::with_chip(SimChip::Stm32F4(
        Stm32F4Sim::stm32f407(),
    )));
    let mut reference = SimReference(sim.sim.clone());
    let options = BenchOptions {
        probe: sim.id.clone(),
        attach: Attach::default(),
        image: None,
        record: Some(dir.clone()),
        notes: Vec::new(),
    };
    dseg_bench::run(&engine, &mut reference, &options)
        .await
        .unwrap();
    let recording = dir.join("reads.dsegrec");
    let mut expectations: Expectations =
        serde_json::from_str(&std::fs::read_to_string(dir.join("reads.json")).unwrap()).unwrap();
    // Pretend the reference had read something else at the first read.
    if let script::StepResult::Read { data } = &mut expectations.expect[1] {
        data[0] ^= 0xFF;
    }
    let err = script::replay(Recording::load(&recording).unwrap(), &expectations)
        .await
        .unwrap_err();
    assert!(err.contains("step 1"), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}
