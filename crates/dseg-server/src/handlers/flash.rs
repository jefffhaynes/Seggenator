//! flash.program and flash.erase, run as jobs.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dseg_api::api::Ctx;
use dseg_api::client::ClientKind;
use dseg_api::error::{ApiError, ApiResult};
use dseg_api::methods::events::EventKind;
use dseg_api::methods::flash::{AfterFlash, FlashErase, FlashOutcome, FlashProgram};
use dseg_api::methods::job::{JobInfo, JobState, Progress};
use dseg_api::methods::session::ImageInfo;
use dseg_api::reply::{Next, Reply};
use dseg_api::state::ImageStatus;
use dseg_api::tier::Tier;
use dseg_engine as engine;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::sid;
use crate::convert::engine_error;
use crate::image::Image;
use crate::session::Ses;
use crate::shared::Shared;
use crate::stepping::{TempBreakpoints, wait_stop};
use crate::symbolic::blocking;

/// Longest flash.program waits for its job before answering.
const MAX_WAIT_MS: u32 = 600_000;

/// What a finished flash job reports.
#[derive(Serialize, Deserialize)]
struct Flashed {
    image: Option<ImageInfo>,
    file: Option<String>,
    erased: Option<String>,
    bytes: u64,
    sectors_erased: u32,
    sectors_skipped: u32,
    verified: Option<bool>,
    duration_ms: u64,
    then: String,
    /// The image went into RAM: the chip has no flash driver and the image lies in RAM.
    #[serde(default)]
    in_ram: bool,
}

/// What a flash job writes.
enum Payload {
    /// An ELF, which also becomes the session's image.
    Elf(Arc<Image>),
    /// An Intel HEX file or a raw binary.
    File {
        path: PathBuf,
        data: engine::FlashImage,
    },
    /// Nothing: erase all of flash (`None`) or a range of bytes, as (address, length).
    Erase(Option<(u64, u32)>),
}

impl Payload {
    fn data(&self) -> ApiResult<engine::FlashImage> {
        Ok(match self {
            Payload::Elf(image) => image.flash_image()?,
            Payload::File { data, .. } => data.clone(),
            Payload::Erase(None) => engine::FlashImage::default(),
            // Programming erased bytes over a range erases its sectors and writes back
            // what lies outside the range, which is an erase of exactly the range.
            Payload::Erase(Some((address, len))) => {
                engine::FlashImage::from_bin(*address, vec![0xFF; *len as usize])
            }
        })
    }

    /// What it is, for confirmations: the file and its hash, or the range erased.
    fn describe(&self, hash: &str) -> String {
        match self {
            Payload::Elf(image) => format!("{} (image {hash})", image.path.display()),
            Payload::File { path, .. } => format!("{} (file {hash})", path.display()),
            Payload::Erase(range) => format!("erase {}", erased_text(*range)),
        }
    }
}

fn erased_text(range: Option<(u64, u32)>) -> String {
    match range {
        None => "all".to_owned(),
        Some((address, len)) => format!("{address:#010x}..{:#010x}", address + u64::from(len)),
    }
}

fn phase_name(p: engine::FlashPhase) -> &'static str {
    match p {
        engine::FlashPhase::Compare => "comparing",
        engine::FlashPhase::Erase => "erasing",
        engine::FlashPhase::Program => "programming",
        engine::FlashPhase::Verify => "verifying",
    }
}

/// Runs from the reset vector to `main` and halts there.
async fn run_to_main(shared: &Shared, ses: &Arc<Ses>) -> ApiResult<String> {
    let core = engine::CoreId(0);
    let address = super::resolve_location(ses, "main")?
        .addresses
        .first()
        .copied()
        .ok_or_else(|| ApiError::not_found("main has no code"))?;
    let mut temps = TempBreakpoints::new(ses, core);
    let result = async {
        temps.add(address, shared).await?;
        let after = shared.events.latest();
        ses.resuming(core);
        ses.engine.resume(core).await.map_err(engine_error)?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        match wait_stop(shared, ses, after, deadline).await? {
            Some(_) => Ok(format!(
                "halted at {}",
                ses.state().pc.map_or("?".into(), |l| l.to_string())
            )),
            None => {
                let _ = ses.engine.halt(core).await;
                Ok("did not reach main within 5 s; halted".to_owned())
            }
        }
    }
    .await;
    temps.clear().await;
    result
}

async fn flash(
    shared: Shared,
    ses: Arc<Ses>,
    payload: Payload,
    verify: bool,
    then: AfterFlash,
    allow_guarded: Vec<engine::GuardedRange>,
    job: Arc<crate::jobs::Job>,
) -> ApiResult<serde_json::Value> {
    let data = payload.data()?;
    let erasing = matches!(payload, Payload::Erase(_));
    let options = engine::FlashOptions {
        verify: verify && !matches!(payload, Payload::Erase(None)),
        erase_all: matches!(payload, Payload::Erase(None)),
        reset_after: match then {
            _ if erasing => None,
            AfterFlash::Run => Some(engine::ResetKind::Run),
            AfterFlash::ResetHalt | AfterFlash::RunToMain => Some(engine::ResetKind::Halt),
            AfterFlash::Halt => None,
        },
        allow_guarded,
        ..Default::default()
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<engine::FlashProgress>();
    let progress_job = job.clone();
    let forward = tokio::spawn(async move {
        while let Some(p) = rx.recv().await {
            progress_job.progress(Progress {
                fraction: if p.total == 0 {
                    0.0
                } else {
                    p.done as f32 / p.total as f32
                },
                stage: phase_name(p.phase).into(),
                message: Some(format!("{} of {} bytes", p.done, p.total)),
            });
        }
    });
    let report = ses.engine.flash(data, options, Some(tx)).await;
    let _ = forward.await;
    let report = report.map_err(engine_error)?;
    let image = match &payload {
        Payload::Elf(image) => {
            ses.set_image(image.clone(), ImageStatus::Matches);
            Some(image.info(ImageStatus::Matches))
        }
        // Flash changed under the session's image, if it has one: compare again.
        _ => {
            if let Some(image) = ses.image() {
                let status = image.compare(&ses.engine).await;
                ses.set_image(image, status);
            }
            None
        }
    };
    let entry = report
        .entry
        .map_or_else(|| "?".to_owned(), |e| format!("{e:#x}"));
    let then_text = match then {
        _ if erasing => "the cores are halted".to_owned(),
        _ if report.reset_skipped => format!(
            "halted where the flash loader left it, not reset: a reset would close the {}'s \
             debug access until the board is power-cycled",
            ses.engine.target().chip
        ),
        AfterFlash::Run if report.in_ram => format!("running from {entry}"),
        AfterFlash::ResetHalt if report.in_ram => {
            format!("halted at its entry point {entry}")
        }
        AfterFlash::Halt if report.in_ram => "the cores are halted".to_owned(),
        AfterFlash::Run => "reset and running".to_owned(),
        AfterFlash::ResetHalt => "reset and halted at the reset vector".to_owned(),
        AfterFlash::Halt => "halted where the flash loader left it".to_owned(),
        AfterFlash::RunToMain => run_to_main(&shared, &ses).await?,
    };
    if shared.config.rtt && !erasing {
        ses.start_rtt();
    }
    let flashed = Flashed {
        image,
        file: match &payload {
            Payload::File { path, .. } => Some(path.display().to_string()),
            _ => None,
        },
        erased: match &payload {
            Payload::Erase(range) => Some(erased_text(*range)),
            _ => None,
        },
        bytes: if erasing { 0 } else { report.bytes_programmed },
        sectors_erased: report.sectors_erased,
        sectors_skipped: report.sectors_skipped,
        verified: (verify && !matches!(payload, Payload::Erase(None))).then_some(report.verified),
        duration_ms: report.elapsed_ms,
        then: then_text,
        in_ram: report.in_ram,
    };
    let done = if erasing {
        format!("{} (erase) finished", job.handle)
    } else if report.in_ram {
        format!(
            "{} (flash) finished: {} bytes loaded into RAM",
            job.handle, report.bytes_programmed
        )
    } else {
        format!(
            "{} (flash) finished: {} bytes programmed",
            job.handle, report.bytes_programmed
        )
    };
    shared.events.push(
        Some(ses.handle),
        EventKind::Job,
        done,
        json!({"job": job.handle}),
    );
    Ok(serde_json::to_value(flashed).unwrap_or_default())
}

/// The name of the file a finished flash job wrote.
fn file_name(f: &Flashed) -> String {
    let path = f
        .image
        .as_ref()
        .map(|i| i.path.clone())
        .or_else(|| f.file.clone())
        .unwrap_or_default();
    std::path::Path::new(&path)
        .file_name()
        .map_or(path.clone(), |n| n.to_string_lossy().into_owned())
}

fn outcome(info: &JobInfo) -> (FlashOutcome, String) {
    let flashed: Option<Flashed> = info
        .result
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let summary = match (&info.job_state, &flashed) {
        (JobState::Done, Some(f)) if f.erased.is_some() => {
            let what = match f.erased.as_deref() {
                Some("all") => "all of flash".to_owned(),
                Some(range) => range.to_owned(),
                None => String::new(),
            };
            let sectors = if f.sectors_erased > 0 {
                format!(" ({} sectors)", f.sectors_erased)
            } else {
                String::new()
            };
            format!(
                "Erased {what}{sectors} in {:.1} s{}; {}.",
                f.duration_ms as f64 / 1000.0,
                match f.verified {
                    Some(true) => ", verified",
                    Some(false) => ", VERIFY FAILED",
                    None => "",
                },
                f.then
            )
        }
        (JobState::Done, Some(f)) if f.in_ram => format!(
            "Loaded {} into RAM: {} bytes{}, in {:.1} s; {}.",
            file_name(f),
            f.bytes,
            match f.verified {
                Some(true) => ", verified",
                Some(false) => ", VERIFY FAILED",
                None => "",
            },
            f.duration_ms as f64 / 1000.0,
            f.then
        ),
        (JobState::Done, Some(f)) => {
            let path = f
                .image
                .as_ref()
                .map(|i| i.path.clone())
                .or_else(|| f.file.clone())
                .unwrap_or_default();
            let name = std::path::Path::new(&path)
                .file_name()
                .map_or(path.clone(), |n| n.to_string_lossy().into_owned());
            format!(
                "Flashed {name}: {} bytes, {} sectors erased{}{}, in {:.1} s; {}.",
                f.bytes,
                f.sectors_erased,
                if f.sectors_skipped > 0 {
                    format!(" ({} unchanged skipped)", f.sectors_skipped)
                } else {
                    String::new()
                },
                match f.verified {
                    Some(true) => ", verified",
                    Some(false) => ", VERIFY FAILED",
                    None => "",
                },
                f.duration_ms as f64 / 1000.0,
                f.then
            )
        }
        (JobState::Running, _) => format!(
            "{} is still flashing{}; call job.wait.",
            info.job,
            info.progress.as_ref().map_or(String::new(), |p| format!(
                ": {} {:.0}%",
                p.stage,
                p.fraction * 100.0
            ))
        ),
        (JobState::Failed, _) => format!(
            "Flashing failed: {}",
            info.error
                .as_ref()
                .map_or("unknown error", |e| e.message.as_str())
        ),
        (JobState::Cancelled, _) => format!(
            "{} was cancelled; flash may be partly programmed.",
            info.job
        ),
        (JobState::Done, None) => format!("{} finished.", info.job),
    };
    (
        FlashOutcome {
            job: info.job,
            job_state: info.job_state,
            progress: info.progress.clone(),
            image: flashed.as_ref().and_then(|f| f.image.clone()),
            file: flashed.as_ref().and_then(|f| f.file.clone()),
            erased: flashed.as_ref().and_then(|f| f.erased.clone()),
            bytes: flashed.as_ref().map(|f| f.bytes),
            sectors_erased: flashed.as_ref().map(|f| f.sectors_erased),
            verified: flashed.as_ref().and_then(|f| f.verified),
            duration_ms: flashed.as_ref().map(|f| f.duration_ms),
        },
        summary,
    )
}

/// Reads the file to flash: an ELF becomes an image with symbols; an Intel HEX file or a
/// raw binary at `base_address` becomes plain data. Returns the payload and its hash.
async fn read_payload(
    ses: &Arc<Ses>,
    path: &str,
    base_address: Option<u64>,
) -> ApiResult<(Payload, String)> {
    let path = PathBuf::from(path);
    let read_path = path.clone();
    let bytes = blocking(move || {
        std::fs::read(&read_path).map_err(|e| {
            ApiError::invalid_params(format!("could not read {}: {e}", read_path.display()))
                .hint("The server reads the file, so give a path it can open, preferably absolute.")
        })
    })
    .await?;
    let hash = crate::image::fnv1a(&bytes);
    let is_elf = bytes.starts_with(b"\x7fELF");
    let is_hex = bytes.first() == Some(&b':');
    if let Some(base) = base_address {
        if is_elf || is_hex {
            return Err(ApiError::invalid_params(format!(
                "base_address is only for raw binaries, and {} is an {} file, which carries its own addresses",
                path.display(),
                if is_elf { "ELF" } else { "Intel HEX" }
            )));
        }
        let data = engine::FlashImage::from_bin(base, bytes);
        return Ok((Payload::File { path, data }, hash));
    }
    if is_elf {
        let image = blocking(move || Image::load(&path).map(Arc::new)).await?;
        return Ok((Payload::Elf(image), hash));
    }
    if is_hex {
        let data = engine::FlashImage::from_bytes(&bytes).map_err(engine_error)?;
        return Ok((Payload::File { path, data }, hash));
    }
    let flash = ses
        .engine
        .target()
        .memory
        .iter()
        .find(|r| r.kind == engine::MemoryKind::Flash)
        .map(|r| r.start);
    let mut error = ApiError::invalid_params(format!(
        "{} is not an ELF or Intel HEX file; to flash it as a raw binary, give base_address",
        path.display()
    ))
    .hint("A raw binary has no addresses of its own: base_address says where its first byte goes, usually the start of flash.");
    if let Some(start) = flash {
        error = error.next(Next::new(
            "flash.program",
            json!({"session": sid(ses), "image": path.display().to_string(), "base_address": format!("{start:#010x}")}),
            format!("Flash it at the start of {}'s flash, {start:#010x}.", ses.chip().name),
        ));
    }
    Err(error)
}

/// The guarded ranges `data` touches.
fn guarded_by(ses: &Ses, data: &engine::FlashImage) -> Vec<engine::GuardedRange> {
    ses.engine
        .target()
        .guarded
        .iter()
        .filter(|g| {
            data.segments.iter().any(|s| {
                let end = s.address + s.data.len() as u64;
                s.address < g.start + g.size && g.start < end
            })
        })
        .cloned()
        .collect()
}

/// Asks for a person's confirmation where one is needed: always for guarded ranges, and
/// for agents' writes when the server is configured so.
fn confirm(
    shared: &Shared,
    ctx: &Ctx,
    ses: &Ses,
    method: &str,
    params: &serde_json::Value,
    what: &str,
    guarded: &[engine::GuardedRange],
) -> ApiResult<()> {
    if !guarded.is_empty() {
        let consequences: Vec<String> = guarded
            .iter()
            .map(|g| format!("{} ({})", g.what, g.consequence))
            .collect();
        shared.confirms.check(
            ctx,
            method,
            Tier::Irreversible,
            Some(ses.handle),
            params,
            format!("{what} including {}", consequences.join("; ")),
        )?;
    } else if shared.config.confirm_writes && ctx.client.kind != ClientKind::Person {
        shared.confirms.check(
            ctx,
            method,
            Tier::Write,
            Some(ses.handle),
            params,
            format!("{what} on {}", ses.chip().name),
        )?;
    }
    Ok(())
}

/// Starts a flash job and answers with its outcome, or its progress after `wait_ms`.
#[allow(clippy::too_many_arguments)]
async fn run_job(
    shared: &Shared,
    ses: &Arc<Ses>,
    kind: &'static str,
    payload: Payload,
    verify: bool,
    then: AfterFlash,
    guarded: Vec<engine::GuardedRange>,
    wait_ms: u32,
) -> ApiResult<Reply<FlashOutcome>> {
    let erasing = matches!(payload, Payload::Erase(_));
    let job = shared.jobs.create(kind, Some(ses.handle));
    let work = flash(
        shared.clone(),
        ses.clone(),
        payload,
        verify,
        then,
        guarded,
        job.clone(),
    );
    let (events, failed_job, session) = (shared.clone(), job.clone(), ses.handle);
    shared.jobs.run(&job, async move {
        let outcome = work.await;
        // Success announces itself; a failure must too, or a client waiting on job
        // events would wait for its whole timeout.
        if let Err(e) = &outcome {
            events.events.push(
                Some(session),
                EventKind::Job,
                format!("{} ({kind}) failed: {}", failed_job.handle, e.message),
                json!({"job": failed_job.handle, "error": e.kind}),
            );
        }
        outcome
    });
    let info = job
        .wait(Duration::from_millis(u64::from(wait_ms.min(MAX_WAIT_MS))))
        .await;
    if let Some(e) = &info.error
        && info.job_state == JobState::Failed
    {
        return Err(e.clone());
    }
    let (data, summary) = outcome(&info);
    let running = info.job_state == JobState::Running;
    let mut reply = Reply::new(summary, data).with_state(ses.state());
    if running {
        reply = reply.next(Next::new(
            "job.wait",
            json!({"job": info.job}),
            if erasing {
                "Wait for erasing to finish."
            } else {
                "Wait for flashing to finish."
            },
        ));
    } else if erasing {
        reply = reply.next(Next::new(
            "flash.program",
            json!({"session": sid(ses), "image": "<path to firmware>"}),
            "Program new firmware.",
        ));
    } else {
        reply = reply.next(Next::new(
            "core.run_until",
            json!({"session": sid(ses), "until": [{"fault": true}], "timeout_ms": 10000}),
            "Let the new firmware run and stop on the first fault.",
        ));
    }
    Ok(reply)
}

pub(crate) async fn program(
    shared: Shared,
    ctx: Ctx,
    p: FlashProgram,
) -> ApiResult<Reply<FlashOutcome>> {
    let ses = shared.session(p.session)?;
    let base = p.base_address.map(|a| a.0);
    let (payload, hash) = match &p.image {
        Some(path) => read_payload(&ses, path, base).await?,
        None if base.is_some() => {
            return Err(ApiError::invalid_params(
                "base_address needs `image`, the raw binary to flash",
            ));
        }
        None => {
            let image = ses.require_image("flashing").map_err(|e| {
                e.hint("Give the file's path as `image`, or load an ELF first with session.load_image.")
            })?;
            let hash = image.hash.clone();
            (Payload::Elf(image), hash)
        }
    };
    let data = payload.data()?;
    if data.segments.iter().all(|s| s.data.is_empty()) {
        return Err(ApiError::invalid_params(format!(
            "{} has nothing to flash",
            p.image.as_deref().unwrap_or("the session's image")
        )));
    }
    let guarded = guarded_by(&ses, &data);
    // A confirmation covers this exact file, not whatever the path holds when the call is
    // repeated: a rebuild between the person's grant and the retry needs a new grant.
    let mut params = serde_json::to_value(&p).unwrap_or_default();
    if let serde_json::Value::Object(o) = &mut params {
        o.insert("image_hash".into(), json!(hash));
    }
    let what = format!("flash {}", payload.describe(&hash));
    confirm(
        &shared,
        &ctx,
        &ses,
        "flash.program",
        &params,
        &what,
        &guarded,
    )?;
    run_job(
        &shared, &ses, "flash", payload, p.verify, p.then, guarded, p.wait_ms,
    )
    .await
}

pub(crate) async fn erase(
    shared: Shared,
    ctx: Ctx,
    p: FlashErase,
) -> ApiResult<Reply<FlashOutcome>> {
    let ses = shared.session(p.session)?;
    let range = match (p.all, p.address, p.length) {
        (true, None, None) => None,
        (false, Some(address), Some(length)) if length > 0 => Some((address.0, length)),
        (false, Some(_), Some(_)) => {
            return Err(ApiError::invalid_params("length must be at least 1"));
        }
        _ => {
            return Err(ApiError::invalid_params(
                "give `all: true` to erase all of flash, or `address` and `length` to erase a range",
            ));
        }
    };
    if let Some((address, length)) = range {
        let end = address + u64::from(length);
        let target = ses.engine.target();
        let inside = target.memory.iter().any(|r| {
            r.kind == engine::MemoryKind::Flash && r.start <= address && end <= r.start + r.size
        });
        if !inside {
            let regions: Vec<String> = target
                .memory
                .iter()
                .filter(|r| r.kind == engine::MemoryKind::Flash)
                .map(|r| format!("{} {:#010x}..{:#010x}", r.name, r.start, r.start + r.size))
                .collect();
            return Err(ApiError::new(
                dseg_api::ErrorKind::OutOfRange,
                format!(
                    "{address:#010x}..{end:#010x} is not inside one flash region of {}",
                    ses.chip().name
                ),
            )
            .hint(format!("Flash regions: {}.", regions.join(", "))));
        }
    }
    let payload = Payload::Erase(range);
    let data = payload.data()?;
    let guarded = guarded_by(&ses, &data);
    let params = serde_json::to_value(&p).unwrap_or_default();
    let what = payload.describe("");
    confirm(&shared, &ctx, &ses, "flash.erase", &params, &what, &guarded)?;
    run_job(
        &shared,
        &ses,
        "erase",
        payload,
        true,
        AfterFlash::Halt,
        guarded,
        p.wait_ms,
    )
    .await
}
