//! Bench harness: runs the same operations through the engine and through a reference
//! debugger on a real board, and reports where they differ.
//!
//! The reference is the probe-rs command line tool ([`probe_rs::ProbeRsCli`]), run as a
//! separate program; probe-rs is never linked in. The engine and the reference take turns
//! on the same probe, so each engine session is closed, and its worker has let go of the
//! probe, before the reference runs.
//!
//! A run makes these checks:
//!
//! 1. **Attach and identify**: the engine attaches and describes the chip.
//! 2. **Reads**: memory both tools must agree on (the start of each flash region, boot
//!    ROMs, ID registers, the core's `CPUID`, the CoreSight ROM table) is read by both.
//! 3. **Flash** (when an image is given): the engine flashes the image and the reference
//!    reads it back; then the reference flashes it and the engine reads it back.
//!
//! With a record directory, each engine session's CMSIS-DAP traffic is saved together
//! with its script and expected results (see [`script`]), and the test suite replays
//! every recording in `crates/dseg-bench/recordings`.

pub mod probe_rs;
pub mod script;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dseg_engine::{Engine, FlashImage, FlashOptions, MemoryKind, ProbeId, Session, TargetInfo};
use serde::Serialize;

use script::{Attach, Expectations, Script, Step, StepResult};

/// A debugger to compare the engine with.
pub trait Reference {
    /// Name for reports, such as `probe-rs`.
    fn name(&self) -> String;

    /// Reads `len` bytes at `address`. Both are multiples of four.
    fn read(&mut self, address: u64, len: usize) -> Result<Vec<u8>, String>;

    /// Programs the image file at `image` (ELF or Intel HEX) and verifies it.
    fn flash(&mut self, image: &Path) -> Result<(), String>;
}

/// What to run.
#[derive(Clone, Debug)]
pub struct BenchOptions {
    /// The engine's id of the probe.
    pub probe: ProbeId,
    /// How the engine attaches.
    pub attach: Attach,
    /// Image to flash, ELF or Intel HEX.
    pub image: Option<PathBuf>,
    /// Directory for recordings and their expectations.
    pub record: Option<PathBuf>,
    /// Notes stored with the recordings, such as the reference's version.
    pub notes: Vec<String>,
}

/// One comparison.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Check {
    /// What was compared.
    pub name: String,
    /// What the engine gave, in brief.
    pub engine: String,
    /// What the reference gave, in brief.
    pub reference: String,
    /// Whether they agree.
    pub agree: bool,
    /// Engine time, in milliseconds.
    pub engine_ms: Option<u64>,
    /// Reference time, in milliseconds. For probe-rs this includes starting the program
    /// and attaching, which engine times do not.
    pub reference_ms: Option<u64>,
}

/// The result of a bench run.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    /// Chip the engine identified.
    pub chip: Option<String>,
    /// The reference's name.
    pub reference: String,
    /// The comparisons, in order.
    pub checks: Vec<Check>,
    /// Recording files written.
    pub recordings: Vec<PathBuf>,
}

impl Report {
    /// Whether every check agreed.
    pub fn all_agree(&self) -> bool {
        self.checks.iter().all(|c| c.agree)
    }

    /// The report as a Markdown table.
    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "Chip: {}\n\n| check | engine | {} | agree | engine ms | {} ms |\n|---|---|---|---|---|---|\n",
            self.chip.as_deref().unwrap_or("unknown"),
            self.reference,
            self.reference
        );
        let ms = |v: Option<u64>| v.map_or_else(String::new, |v| v.to_string());
        for c in &self.checks {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} |\n",
                c.name,
                c.engine,
                c.reference,
                if c.agree { "yes" } else { "**no**" },
                ms(c.engine_ms),
                ms(c.reference_ms)
            ));
        }
        out
    }
}

/// How long to wait for an engine session to let go of the probe.
const RELEASE: Duration = Duration::from_secs(30);

/// Runs the checks. See the [crate docs](self).
pub async fn run(
    engine: &Engine,
    reference: &mut dyn Reference,
    options: &BenchOptions,
) -> Result<Report, dseg_engine::Error> {
    let mut report = Report {
        reference: reference.name(),
        ..Report::default()
    };

    // Attach, identify and read.
    let started = Instant::now();
    let session = open(engine, options, "reads", &mut report).await?;
    let attach_ms = started.elapsed().as_millis() as u64;
    let target = session.target().clone();
    report.chip = Some(target.chip.clone());
    report.checks.push(Check {
        name: "attach and identify".into(),
        engine: format!(
            "{} ({})",
            target.chip,
            target
                .cores
                .iter()
                .map(|c| c.core_type.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        reference: String::new(),
        agree: true,
        engine_ms: Some(attach_ms),
        reference_ms: None,
    });
    let plan = read_plan(&target);
    let mut steps = vec![Step::Identify];
    let mut engine_results = script::run(&session, &steps).await;
    let mut engine_times = Vec::new();
    for &(_, address, len) in &plan {
        let step = Step::Read { address, len };
        let t = Instant::now();
        engine_results.extend(script::run(&session, std::slice::from_ref(&step)).await);
        engine_times.push(t.elapsed().as_millis() as u64);
        steps.push(step);
    }
    session.close_and_wait(RELEASE).await?;

    let mut expect = vec![engine_results[0].clone()];
    for (i, (name, address, len)) in plan.iter().enumerate() {
        let ours = &engine_results[i + 1];
        let t = Instant::now();
        let theirs = reference.read(*address, *len);
        let reference_ms = t.elapsed().as_millis() as u64;
        let (agree, reference_text, expected) = match (&theirs, ours) {
            (Ok(data), StepResult::Read { data: mine }) => (
                data == mine,
                script::brief(&StepResult::Read { data: data.clone() }),
                StepResult::Read { data: data.clone() },
            ),
            (Ok(data), _) => (
                false,
                script::brief(&StepResult::Read { data: data.clone() }),
                StepResult::Read { data: data.clone() },
            ),
            // Both failing is agreement; the expectation keeps the engine's failure.
            (Err(e), StepResult::Failed { .. }) => (true, e.clone(), ours.clone()),
            (Err(e), _) => (false, e.clone(), ours.clone()),
        };
        report.checks.push(Check {
            name: format!("read {name} ({len} bytes at {address:#010x})"),
            engine: script::brief(ours),
            reference: reference_text,
            agree,
            engine_ms: Some(engine_times[i]),
            reference_ms: Some(reference_ms),
        });
        expect.push(expected);
    }
    save(
        options,
        Script {
            name: "reads".into(),
            attach: options.attach.clone(),
            steps,
        },
        expect,
    )?;

    if let Some(path) = &options.image {
        flash_checks(engine, reference, options, path, &mut report).await?;
    }
    Ok(report)
}

/// Flashes with the engine and reads back with the reference, then the other way round.
async fn flash_checks(
    engine: &Engine,
    reference: &mut dyn Reference,
    options: &BenchOptions,
    path: &Path,
    report: &mut Report,
) -> Result<(), dseg_engine::Error> {
    let bytes = std::fs::read(path)
        .map_err(|e| dseg_engine::Error::Image(format!("cannot read {}: {e}", path.display())))?;
    let image = FlashImage::from_bytes(&bytes)?;

    // The engine flashes.
    let session = open(engine, options, "flash", report).await?;
    let step = Step::Flash {
        segments: image.segments.clone(),
        options: FlashOptions::default(),
    };
    let t = Instant::now();
    let flashed = script::run(&session, std::slice::from_ref(&step)).await;
    let engine_ms = t.elapsed().as_millis() as u64;
    session.close_and_wait(RELEASE).await?;
    let ok = matches!(flashed[0], StepResult::Flash { verified: true, .. });
    let mut readback = String::new();
    let mut agree = ok;
    let t = Instant::now();
    for segment in &image.segments {
        match read_covering(reference, segment.address, segment.data.len()) {
            Ok(data) if data == segment.data => {}
            Ok(data) => {
                agree = false;
                let at = data.iter().zip(&segment.data).position(|(a, b)| a != b);
                readback = format!(
                    "differs at {:#010x}",
                    segment.address + at.unwrap_or(0) as u64
                );
                break;
            }
            Err(e) => {
                agree = false;
                readback = e;
                break;
            }
        }
    }
    if agree {
        readback = format!("read back {} bytes, all match", image.len());
    }
    report.checks.push(Check {
        name: format!("engine flashes {}, reference reads back", path.display()),
        engine: script::brief(&flashed[0]),
        reference: readback,
        agree,
        engine_ms: Some(engine_ms),
        reference_ms: Some(t.elapsed().as_millis() as u64),
    });
    save(
        options,
        Script {
            name: "flash".into(),
            attach: options.attach.clone(),
            steps: vec![step],
        },
        flashed,
    )?;

    // The reference flashes; the engine reads back.
    let t = Instant::now();
    let theirs = reference.flash(path);
    let reference_ms = t.elapsed().as_millis() as u64;
    let session = open(engine, options, "readback", report).await?;
    let steps: Vec<Step> = image
        .segments
        .iter()
        .map(|s| Step::Read {
            address: s.address,
            len: s.data.len(),
        })
        .collect();
    let t = Instant::now();
    let results = script::run(&session, &steps).await;
    let engine_ms = t.elapsed().as_millis() as u64;
    session.close_and_wait(RELEASE).await?;
    let matches = results
        .iter()
        .zip(&image.segments)
        .all(|(r, s)| matches!(r, StepResult::Read { data } if *data == s.data));
    report.checks.push(Check {
        name: format!("reference flashes {}, engine reads back", path.display()),
        engine: if matches {
            format!("read back {} bytes, all match", image.len())
        } else {
            "read back differs from the image".into()
        },
        reference: match &theirs {
            Ok(()) => "flashed and verified".into(),
            Err(e) => e.clone(),
        },
        agree: matches && theirs.is_ok(),
        engine_ms: Some(engine_ms),
        reference_ms: Some(reference_ms),
    });
    let expect = image
        .segments
        .iter()
        .map(|s| StepResult::Read {
            data: s.data.clone(),
        })
        .collect();
    save(
        options,
        Script {
            name: "readback".into(),
            attach: options.attach.clone(),
            steps,
        },
        expect,
    )
}

/// Reads with the reference, widening the range to whole words.
fn read_covering(
    reference: &mut dyn Reference,
    address: u64,
    len: usize,
) -> Result<Vec<u8>, String> {
    let start = address & !3;
    let end = (address + len as u64).div_ceil(4) * 4;
    let data = reference.read(start, (end - start) as usize)?;
    let skip = (address - start) as usize;
    Ok(data[skip..skip + len].to_vec())
}

/// Opens an engine session, recording it to `NAME.dsegrec` when recording.
async fn open(
    engine: &Engine,
    options: &BenchOptions,
    name: &str,
    report: &mut Report,
) -> Result<Session, dseg_engine::Error> {
    let record = options
        .record
        .as_ref()
        .map(|dir| dir.join(format!("{name}.dsegrec")));
    if let Some(path) = &record {
        report.recordings.push(path.clone());
    }
    engine
        .open(&options.probe, options.attach.session_options(record))
        .await
}

/// Writes `NAME.json` beside the recording, when recording.
fn save(
    options: &BenchOptions,
    script: Script,
    expect: Vec<StepResult>,
) -> Result<(), dseg_engine::Error> {
    let Some(dir) = &options.record else {
        return Ok(());
    };
    let path = dir.join(format!("{}.json", script.name));
    let expectations = Expectations {
        script,
        expect,
        notes: options.notes.clone(),
    };
    let text = serde_json::to_string_pretty(&expectations)
        .map_err(|e| dseg_engine::Error::InvalidArgument(e.to_string()))?;
    std::fs::write(&path, text).map_err(|e| {
        dseg_engine::Error::InvalidArgument(format!("cannot write {}: {e}", path.display()))
    })
}

/// What to read on a chip: (name, address, length), all word-aligned.
pub fn read_plan(target: &TargetInfo) -> Vec<(String, u64, usize)> {
    let mut plan = Vec::new();
    let mut flash_seen = 0;
    for region in &target.memory {
        let take = |max: u64| region.size.min(max) as usize / 4 * 4;
        match region.kind {
            MemoryKind::Flash if region.erase_size.is_some() && flash_seen < 2 => {
                flash_seen += 1;
                plan.push((region.name.clone(), region.start, take(1024)));
            }
            MemoryKind::Rom => plan.push((region.name.clone(), region.start, take(256))),
            _ => {}
        }
    }
    let family: &[(&str, u64, usize)] = match target.family.as_deref() {
        Some("stm32f4") => &[
            ("DBGMCU_IDCODE", 0xE004_2000, 4),
            ("unique ID and flash size", 0x1FFF_7A10, 20),
        ],
        Some("nrf52") => &[("FICR", 0x1000_0000, 0x400)],
        Some("rp2040") => &[("CHIP_ID", 0x4000_0000, 4)],
        _ => &[],
    };
    plan.extend(family.iter().map(|&(n, a, l)| (n.to_owned(), a, l)));
    plan.push(("CPUID".into(), 0xE000_ED00, 4));
    plan.push(("ROM table identification".into(), 0xE00F_FFD0, 48));
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_marks_disagreements() {
        let report = Report {
            chip: Some("X".into()),
            reference: "ref".into(),
            checks: vec![Check {
                name: "read".into(),
                engine: "00".into(),
                reference: "01".into(),
                agree: false,
                engine_ms: Some(1),
                reference_ms: None,
            }],
            recordings: Vec::new(),
        };
        let md = report.to_markdown();
        assert!(md.contains("| read | 00 | 01 | **no** | 1 |  |"), "{md}");
        assert!(!report.all_agree());
    }
}
