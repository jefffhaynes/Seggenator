//! flash.program, run as a job.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dbg_api::api::Ctx;
use dbg_api::client::ClientKind;
use dbg_api::error::{ApiError, ApiResult};
use dbg_api::methods::events::EventKind;
use dbg_api::methods::flash::{AfterFlash, FlashOutcome, FlashProgram};
use dbg_api::methods::job::{JobInfo, JobState, Progress};
use dbg_api::methods::session::ImageInfo;
use dbg_api::reply::{Next, Reply};
use dbg_api::state::ImageStatus;
use dbg_api::tier::Tier;
use dbg_engine as engine;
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
    image: ImageInfo,
    bytes: u64,
    sectors_erased: u32,
    sectors_skipped: u32,
    verified: Option<bool>,
    duration_ms: u64,
    then: String,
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
    image: Arc<Image>,
    verify: bool,
    then: AfterFlash,
    allow_guarded: Vec<engine::GuardedRange>,
    job: Arc<crate::jobs::Job>,
) -> ApiResult<serde_json::Value> {
    let data = image.flash_image()?;
    let options = engine::FlashOptions {
        verify,
        reset_after: match then {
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
    ses.set_image(image.clone(), ImageStatus::Matches);
    let then_text = match then {
        AfterFlash::Run => "reset and running".to_owned(),
        AfterFlash::ResetHalt => "reset and halted at the reset vector".to_owned(),
        AfterFlash::Halt => "halted where the flash loader left it".to_owned(),
        AfterFlash::RunToMain => run_to_main(&shared, &ses).await?,
    };
    if shared.config.rtt {
        ses.start_rtt();
    }
    let flashed = Flashed {
        image: image.info(ImageStatus::Matches),
        bytes: report.bytes_programmed,
        sectors_erased: report.sectors_erased,
        sectors_skipped: report.sectors_skipped,
        verified: verify.then_some(report.verified),
        duration_ms: report.elapsed_ms,
        then: then_text,
    };
    shared.events.push(
        Some(ses.handle),
        EventKind::Job,
        format!(
            "{} (flash) finished: {} bytes programmed",
            job.handle, report.bytes_programmed
        ),
        json!({"job": job.handle}),
    );
    Ok(serde_json::to_value(flashed).unwrap_or_default())
}

fn outcome(info: &JobInfo) -> (FlashOutcome, String) {
    let flashed: Option<Flashed> = info
        .result
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let summary = match (&info.job_state, &flashed) {
        (JobState::Done, Some(f)) => {
            let name = std::path::Path::new(&f.image.path)
                .file_name()
                .map_or(f.image.path.clone(), |n| n.to_string_lossy().into_owned());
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
            image: flashed.as_ref().map(|f| f.image.clone()),
            bytes: flashed.as_ref().map(|f| f.bytes),
            sectors_erased: flashed.as_ref().map(|f| f.sectors_erased),
            verified: flashed.as_ref().and_then(|f| f.verified),
            duration_ms: flashed.as_ref().map(|f| f.duration_ms),
        },
        summary,
    )
}

pub(crate) async fn program(
    shared: Shared,
    ctx: Ctx,
    p: FlashProgram,
) -> ApiResult<Reply<FlashOutcome>> {
    let ses = shared.session(p.session)?;
    let image = match &p.image {
        Some(path) => {
            let path = PathBuf::from(path);
            blocking(move || Image::load(&path).map(Arc::new)).await?
        }
        None => ses.require_image("flashing").map_err(|e| {
            e.hint("Give the ELF's path as `image`, or load it first with session.load_image.")
        })?,
    };
    let segments = image.symbols.summary().segments;
    if segments.is_empty() {
        return Err(ApiError::invalid_params(format!(
            "{} has no loadable segments to flash",
            image.path.display()
        )));
    }
    let target = ses.engine.target();
    let guarded: Vec<engine::GuardedRange> = target
        .guarded
        .iter()
        .filter(|g| {
            segments.iter().any(|s| {
                let end = s.address + s.data.len() as u64;
                s.address < g.start + g.size && g.start < end
            })
        })
        .cloned()
        .collect();
    // A confirmation covers this exact image, not whatever the path holds when the call is
    // repeated: a rebuild between the person's grant and the retry needs a new grant.
    let mut params = serde_json::to_value(&p).unwrap_or_default();
    if let serde_json::Value::Object(o) = &mut params {
        o.insert("image_hash".into(), json!(image.hash));
    }
    if !guarded.is_empty() {
        let what: Vec<String> = guarded
            .iter()
            .map(|g| format!("{} ({})", g.what, g.consequence))
            .collect();
        shared.confirms.check(
            &ctx,
            "flash.program",
            Tier::Irreversible,
            Some(ses.handle),
            &params,
            format!(
                "flash {} (image {}) including {}",
                image.path.display(),
                image.hash,
                what.join("; ")
            ),
        )?;
    } else if shared.config.confirm_writes && ctx.client.kind != ClientKind::Person {
        shared.confirms.check(
            &ctx,
            "flash.program",
            Tier::Write,
            Some(ses.handle),
            &params,
            format!(
                "flash {} (image {}) to {}",
                image.path.display(),
                image.hash,
                ses.chip().name
            ),
        )?;
    }
    let job = shared.jobs.create("flash", Some(ses.handle));
    let work = flash(
        shared.clone(),
        ses.clone(),
        image,
        p.verify,
        p.then,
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
                format!("{} (flash) failed: {}", failed_job.handle, e.message),
                json!({"job": failed_job.handle, "error": e.kind}),
            );
        }
        outcome
    });
    let info = job
        .wait(Duration::from_millis(u64::from(p.wait_ms.min(MAX_WAIT_MS))))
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
            "Wait for flashing to finish.",
        ));
    } else {
        reply = reply.next(Next::new(
            "core.run_until",
            json!({"session": sid(&ses), "until": [{"fault": true}], "timeout_ms": 10000}),
            "Let the new firmware run and stop on the first fault.",
        ));
    }
    Ok(reply)
}
