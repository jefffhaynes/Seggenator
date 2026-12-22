//! probe.*, session.* and chip.*.

use std::path::PathBuf;
use std::sync::Arc;

use dseg_api::api::Ctx;
use dseg_api::error::{ApiError, ApiResult, ErrorKind};
use dseg_api::handle::ProbeHandle;
use dseg_api::methods::chip::{
    ChipDetail, ChipInfo, ChipMatch, ChipMatches, ChipSearch, CoreInfo, DebugFeatures, MemoryRegion,
};
use dseg_api::methods::probe::{ProbeInfo, ProbeList, Probes};
use dseg_api::methods::session::{
    ConnectMode, ImageInfo, SessionClose, SessionClosed, SessionInfo, SessionList,
    SessionLoadImage, SessionOpen, SessionOpened, SessionStatus, Sessions, StatusDetail,
};
use dseg_api::reply::{Next, Reply};
use dseg_api::state::ImageStatus;
use dseg_api::values::Addr;
use dseg_engine as engine;
use serde_json::json;

use super::sid;
use crate::convert::{engine_error, memory_kind};
use crate::image::Image;
use crate::session::Ses;
use crate::shared::{Shared, close_session};
use crate::symbolic::blocking;

fn kind_name(kind: engine::ProbeKind) -> &'static str {
    match kind {
        engine::ProbeKind::CmsisDap => "cmsis-dap",
        engine::ProbeKind::StLink => "st-link",
        engine::ProbeKind::JLink => "j-link",
        engine::ProbeKind::Simulated => "simulator",
        engine::ProbeKind::Replay => "replay",
    }
}

pub(crate) async fn probes(shared: Shared, _ctx: Ctx, _p: ProbeList) -> ApiResult<Reply<Probes>> {
    let found = shared.engine.probes().await.map_err(engine_error)?;
    let probes: Vec<ProbeInfo> = found
        .iter()
        .map(|d| {
            let ses = d
                .session
                .and_then(|s| shared.find_session(dseg_api::SessionHandle(s.0)));
            let open = ses
                .as_ref()
                .map(|s| (s.engine.probe_info().clone(), s.engine.state()));
            let mut capabilities = Vec::new();
            if let Some((info, _)) = &open {
                let c = &info.capabilities;
                for (has, name) in [
                    (c.swd, "swd"),
                    (c.jtag, "jtag"),
                    (c.swo, "swo"),
                    (c.target_voltage, "vtref"),
                    (c.target_power, "target_power"),
                    (c.probe_side_rtt, "probe_side_rtt"),
                ] {
                    if has {
                        capabilities.push(name.to_owned());
                    }
                }
            }
            ProbeInfo {
                probe: ProbeHandle::new(d.id.0.clone()),
                name: d.name.clone(),
                serial: d.serial_number.clone().unwrap_or_default(),
                kind: kind_name(d.kind).into(),
                firmware: open.as_ref().and_then(|(i, _)| i.firmware.clone()),
                vtref_v: open
                    .as_ref()
                    .and_then(|(_, s)| s.target_voltage_mv)
                    .map(|mv| f32::from(mv) / 1000.0),
                capabilities,
                session: d.session.map(|s| dseg_api::SessionHandle(s.0)),
                note: ses.as_ref().map(|s| {
                    if !s.engine.is_open() {
                        return format!(
                            "{} was open on it when it stopped answering; opening a session \
                             on it closes that one.",
                            s.handle
                        );
                    }
                    format!(
                        "In use by {} ({}{}).",
                        s.handle,
                        s.chip().name,
                        s.state()
                            .controlled_by
                            .map_or(String::new(), |c| format!(", controlled by {c}"))
                    )
                }),
            }
        })
        .collect();
    let summary = match probes.len() {
        0 => "No probes are plugged in.".to_owned(),
        n => format!(
            "{n} probe{}: {}.",
            if n == 1 { "" } else { "s" },
            probes
                .iter()
                .map(|p| match p.session {
                    Some(s) => format!("{} {} (open as {s})", p.probe, p.name),
                    None => format!("{} {}", p.probe, p.name),
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    let mut reply = Reply::new(summary, Probes { probes: Vec::new() });
    let free = probes
        .iter()
        .find(|p| p.session.is_none_or(|s| shared.is_dead(s)));
    if let Some(free) = free {
        reply = reply.next(Next::new(
            "session.open",
            json!({"probe": free.probe}),
            "Attach to the target behind it.",
        ));
    }
    reply.data.probes = probes;
    Ok(reply)
}

/// The probe to open: the one named, or the only free one.
async fn pick_probe(shared: &Shared, probe: Option<ProbeHandle>) -> ApiResult<engine::ProbeId> {
    if let Some(p) = probe {
        return Ok(engine::ProbeId(p.id().to_owned()));
    }
    let found = shared.engine.probes().await.map_err(engine_error)?;
    let free: Vec<_> = found
        .iter()
        .filter(|d| {
            d.session
                .is_none_or(|s| shared.is_dead(dseg_api::SessionHandle(s.0)))
        })
        .collect();
    match (found.len(), free.len()) {
        (0, _) => Err(
            ApiError::new(ErrorKind::ProbeNotFound, "no probe is plugged in")
                .hint("Plug in a probe and connect it to the target's debug header."),
        ),
        (1, _) => Ok(found[0].id.clone()),
        (_, 1) => Ok(free[0].id.clone()),
        (n, _) => Err(ApiError::invalid_params(format!(
            "{n} probes are plugged in; say which with \"probe\": {}",
            found
                .iter()
                .map(|d| format!("probe:{} ({})", d.id, d.name))
                .collect::<Vec<_>>()
                .join(", ")
        ))
        .next(Next::new("probe.list", json!({}), "See the probes."))),
    }
}

async fn load(path: String) -> ApiResult<Arc<Image>> {
    blocking(move || Image::load(&PathBuf::from(path)).map(Arc::new)).await
}

/// Loads an image into a session, compares it with the target and restarts RTT with it.
async fn attach_image(shared: &Shared, ses: &Arc<Ses>, path: String) -> ApiResult<ImageInfo> {
    let image = load(path).await?;
    let status = image.compare(&ses.engine).await;
    ses.set_image(image.clone(), status);
    if shared.config.rtt {
        ses.start_rtt();
    }
    Ok(image.info(status))
}

fn image_sentence(info: &ImageInfo) -> String {
    let name = std::path::Path::new(&info.path)
        .file_name()
        .map_or(info.path.clone(), |n| n.to_string_lossy().into_owned());
    let status = match info.status {
        ImageStatus::Matches => "it matches the target's memory",
        ImageStatus::Differs => {
            "it differs from the code in the target's memory, so source lines may be wrong \
             until it is flashed or loaded"
        }
        ImageStatus::Unchecked => "the target's memory could not be compared with it",
        ImageStatus::None => "",
    };
    let debug = if info.debug_info {
        format!("{} functions, {} variables", info.functions, info.variables)
    } else {
        "no debug information, so only function names".to_owned()
    };
    format!("{name}: {debug}; {status}.")
}

pub(crate) async fn open(
    shared: Shared,
    ctx: Ctx,
    p: SessionOpen,
) -> ApiResult<Reply<SessionOpened>> {
    let _opening = shared.opening.lock().await;
    if *shared.stopping.borrow() {
        return Err(
            ApiError::new(ErrorKind::Transport, "the debug server is stopping")
                .hint("Connect again in a moment; every dseg command starts a new debug server when none is running."),
        );
    }
    let probe = pick_probe(&shared, p.probe).await?;
    let mut existing = shared
        .sessions()
        .into_iter()
        .find(|s| s.probe.id() == probe.0);
    // A session whose probe stopped answering never recovers, and still holds the probe.
    if let Some(dead) = existing.take_if(|s| !s.engine.is_open()) {
        close_session(&shared, &dead, false).await;
    }
    // Joining: a session on this probe is already open.
    if let Some(existing) = existing {
        let mut image = existing.image().map(|i| i.info(existing.image_status()));
        if let Some(path) = p.image
            && image.as_ref().is_none_or(|i| i.path != path)
        {
            image = Some(attach_image(&shared, &existing, path).await?);
        }
        let mut summary = format!(
            "{} was already open on {}: {}, {}. You share it{}.",
            existing.handle,
            existing.probe,
            existing.chip().name,
            existing.state().run,
            existing
                .state()
                .controlled_by
                .map_or(String::new(), |c| format!("; {c} controls it"))
        );
        // Joining never halts or resets a session others are using; say so, so that a
        // caller who asked for it does not assume it happened.
        let asked = match p.connect {
            ConnectMode::Attach => None,
            ConnectMode::Halt => Some(("halted", "core.halt")),
            ConnectMode::ResetHalt => Some(("reset", "core.reset")),
        };
        if let Some((done, method)) = asked {
            summary.push_str(&format!(
                " It was not {done} on joining; call {method} for that."
            ));
        }
        return Ok(Reply::new(
            summary,
            SessionOpened {
                session: existing.handle,
                probe: existing.probe.clone(),
                chip: existing.chip(),
                image,
                opened: false,
            },
        )
        .with_state(existing.state()));
    }
    let options = engine::SessionOptions {
        chip: p.chip.clone(),
        packs: p
            .pack
            .iter()
            .map(PathBuf::from)
            .chain(shared.config.packs.iter().cloned())
            .collect(),
        clock_hz: p.speed_khz.map(|k| k * 1000),
        connect_under_reset: p.connect == ConnectMode::ResetHalt,
        halt: p.connect != ConnectMode::Attach,
        catch_faults: p.catch_faults.unwrap_or(true),
        ..Default::default()
    };
    let session = shared
        .engine
        .open(&probe, options)
        .await
        .map_err(engine_error)?;
    let ses = Arc::new(Ses::new(session));
    shared.insert_session(ses.clone());
    ses.touch_client(&ctx.client);
    if p.connect != ConnectMode::Attach {
        // Halting is a control action: the opener takes the lease.
        let _ = ses.claim(&ctx.client, shared.config.lease_idle, false);
    }
    let path = p.image.or_else(|| {
        shared
            .config
            .images
            .iter()
            .find(|(id, _)| *id == probe)
            .map(|(_, path)| path.display().to_string())
    });
    let image = match path {
        Some(path) => match attach_image(&shared, &ses, path).await {
            Ok(info) => Some(info),
            Err(e) => {
                close_session(&shared, &ses, false).await;
                return Err(e);
            }
        },
        None => {
            if shared.config.rtt {
                ses.start_rtt();
            }
            None
        }
    };
    let state = ses.state();
    let chip = ses.chip();
    let mut summary = format!(
        "Opened {} on {}: {} ({}), {}",
        ses.handle, ses.probe, chip.name, chip.core, state.run
    );
    if let Some(pc) = &state.pc
        && state.run != dseg_api::RunState::Running
    {
        summary.push_str(&format!(" at {pc}"));
    }
    summary.push('.');
    if let Some(i) = &image {
        summary.push_str(&format!(" Image {}", image_sentence(i)));
    }
    let mut reply = Reply::new(
        summary,
        SessionOpened {
            session: ses.handle,
            probe: ses.probe.clone(),
            chip,
            image: image.clone(),
            opened: true,
        },
    )
    .with_state(state);
    if image.is_none() {
        reply = reply.next(Next::new(
            "session.load_image",
            json!({"session": sid(&ses), "path": "<path to firmware.elf>"}),
            "Load the firmware's ELF for function names, source lines and variables.",
        ));
    }
    reply = reply.next(Next::new(
        "core.run_until",
        json!({"session": sid(&ses), "until": [{"fault": true}], "timeout_ms": 10000}),
        "Let it run and stop on the first fault.",
    ));
    Ok(reply)
}

pub(crate) async fn close(
    shared: Shared,
    _ctx: Ctx,
    p: SessionClose,
) -> ApiResult<Reply<SessionClosed>> {
    let ses = shared.session(p.session)?;
    close_session(&shared, &ses, p.resume).await;
    Ok(Reply::new(
        format!(
            "Closed {} and released {}{}.",
            ses.handle,
            ses.probe,
            if p.resume { "; the target runs" } else { "" }
        ),
        SessionClosed {
            session: ses.handle,
        },
    ))
}

fn info(ses: &Ses) -> SessionInfo {
    SessionInfo {
        session: ses.handle,
        probe: ses.probe.clone(),
        chip: ses.chip(),
        state: ses.state(),
        clients: ses.clients(),
    }
}

pub(crate) async fn list(shared: Shared, _ctx: Ctx, _p: SessionList) -> ApiResult<Reply<Sessions>> {
    let sessions: Vec<SessionInfo> = shared.sessions().iter().map(|s| info(s)).collect();
    let summary = match sessions.len() {
        0 => "No session is open.".to_owned(),
        _ => {
            sessions
                .iter()
                .map(|s| {
                    format!(
                        "{}: {} on {}, {}",
                        s.session, s.chip.name, s.probe, s.state.run
                    )
                })
                .collect::<Vec<_>>()
                .join("; ")
                + "."
        }
    };
    let mut reply = Reply::new(summary, Sessions { sessions });
    if reply.data.sessions.is_empty() {
        reply = reply.next(Next::new(
            "probe.list",
            json!({}),
            "See the probes to open a session on.",
        ));
    }
    Ok(reply)
}

pub(crate) async fn status(
    shared: Shared,
    _ctx: Ctx,
    p: SessionStatus,
) -> ApiResult<Reply<StatusDetail>> {
    let ses = shared.session(p.session)?;
    let state = ses.state();
    let image = ses.image().map(|i| i.info(ses.image_status()));
    let breakpoints = ses.breakpoint_infos();
    let rtt = ses.rtt_status();
    let mut summary = format!("{}: {} is {}", ses.handle, ses.chip().name, state.run);
    if let Some(pc) = &state.pc
        && state.run != dseg_api::RunState::Running
    {
        summary.push_str(&format!(" at {pc}"));
    }
    if let Some(r) = &state.halt_reason {
        summary.push_str(&format!(" ({r})"));
    }
    summary.push('.');
    match &image {
        Some(i) => summary.push_str(&format!(" Image {}", image_sentence(i))),
        None => summary.push_str(" No image loaded."),
    }
    if !breakpoints.is_empty() {
        summary.push_str(&format!(" {} breakpoint(s).", breakpoints.len()));
    }
    if let Some(r) = &rtt {
        if r.attached {
            summary.push_str(&format!(" RTT: {} records.", r.records));
        } else if let Some(w) = &r.waiting_for {
            summary.push_str(&format!(" RTT is waiting for {w}."));
        }
    }
    Ok(Reply::new(
        summary,
        StatusDetail {
            chip: ses.chip(),
            image,
            breakpoints,
            rtt,
            clients: ses.clients(),
        },
    )
    .with_state(state))
}

pub(crate) async fn load_image(
    shared: Shared,
    _ctx: Ctx,
    p: SessionLoadImage,
) -> ApiResult<Reply<ImageInfo>> {
    let ses = shared.session(p.session)?;
    let info = attach_image(&shared, &ses, p.path).await?;
    let mut reply = Reply::new(format!("Loaded {}", image_sentence(&info)), info.clone())
        .with_state(ses.state());
    if info.status == ImageStatus::Differs {
        reply = reply.next(Next::new(
            "flash.program",
            json!({"session": sid(&ses)}),
            "Flash this image so the target runs it.",
        ));
    }
    reply = reply.next(Next::new(
        "sym.lookup",
        json!({"session": sid(&ses), "query": "main"}),
        "Find functions and variables by name or pattern.",
    ));
    Ok(reply)
}

pub(crate) async fn chip(shared: Shared, _ctx: Ctx, p: ChipInfo) -> ApiResult<Reply<ChipDetail>> {
    let ses = shared.session(p.session)?;
    let target = ses.engine.target();
    let swo = ses.engine.probe_info().capabilities.swo;
    let cores: Vec<CoreInfo> = target
        .cores
        .iter()
        .map(|c| CoreInfo {
            index: c.id.0,
            arch: c.arch.clone(),
            fpu: c.has_fpu,
            trustzone: c.arch.contains("v8") && c.arch.contains("main"),
        })
        .collect();
    let memory: Vec<MemoryRegion> = target
        .memory
        .iter()
        .map(|m| MemoryRegion {
            name: m.name.clone(),
            kind: memory_kind(m.kind).into(),
            start: Addr(m.start),
            size: m.size,
        })
        .collect();
    let first = target.cores.first();
    let debug = DebugFeatures {
        breakpoints: first.map_or(0, |c| c.breakpoints),
        watchpoints: first.map_or(0, |c| c.watchpoints),
        background_reads: true,
        swo,
    };
    let summary = format!(
        "{}{}: {} core{} ({}), {}; {} breakpoints, {} watchpoints.",
        target.chip,
        target
            .vendor
            .as_ref()
            .map_or(String::new(), |v| format!(" by {v}")),
        cores.len(),
        if cores.len() == 1 { "" } else { "s" },
        first.map_or("unknown core".to_owned(), |c| c.core_type.clone()),
        memory
            .iter()
            .map(|m| format!("{} {} KiB at {}", m.name, m.size / 1024, m.start))
            .collect::<Vec<_>>()
            .join(", "),
        debug.breakpoints,
        debug.watchpoints
    );
    let summary = match &target.source {
        Some(source) => format!("{summary} Described by {source}."),
        None => summary,
    };
    Ok(Reply::new(
        summary,
        ChipDetail {
            name: target.chip.clone(),
            vendor: target.vendor.clone(),
            cores,
            memory,
            debug,
            source: target.source.clone(),
        },
    )
    .with_state(ses.state()))
}

/// The most chips chip.search lists when the call does not say.
const SEARCH_LIMIT: u32 = 20;

/// The chips that the CMSIS-Packs on this machine describe, by name.
pub(crate) async fn search(
    shared: Shared,
    _ctx: Ctx,
    p: ChipSearch,
) -> ApiResult<Reply<ChipMatches>> {
    let limit = p.limit.unwrap_or(SEARCH_LIMIT).clamp(1, 500) as usize;
    let mut places: Vec<PathBuf> = Vec::new();
    if let Some(pack) = &p.pack {
        let path = PathBuf::from(pack);
        if !path.exists() {
            return Err(ApiError::new(
                ErrorKind::InvalidParams,
                format!("pack {pack}: there is no such file or directory on the server's machine"),
            ));
        }
        places.push(path);
    }
    places.extend(shared.config.packs.iter().cloned());
    places.extend(engine::packs::pack_root());
    let mut library = engine::packs::Library::new();
    for place in &places {
        library.add(place.clone());
    }
    let query = p.query.trim().to_owned();
    let lookup = query.clone();
    let (mut found, missing) = blocking(move || {
        let found = library.search(&lookup, limit + 1);
        // A search that finds nothing borrows the lookup's advice on which pack to install.
        let missing = if found.is_empty() && !lookup.is_empty() {
            match library.find(&lookup) {
                Err(engine::packs::Error::NotFound(message)) => Some(message),
                _ => None,
            }
        } else {
            None
        };
        Ok((found, missing))
    })
    .await?;
    let truncated = found.len() > limit;
    found.truncate(limit);
    let chips: Vec<ChipMatch> = found
        .into_iter()
        .map(|d| ChipMatch {
            name: d.name,
            vendor: d.vendor,
            family: d.family,
            cores: d.cores,
            flash: d.flash,
            ram: d.ram,
            pack: d.pack,
        })
        .collect();
    let built_in = engine::built_in_family(&query);
    let mut summary = match chips.len() {
        0 => match missing {
            Some(message) => format!("{}.", capitalise(&message)),
            None => format!("No chip in the CMSIS-Packs matches \"{query}\"."),
        },
        n => format!(
            "{}{} chip{} match \"{query}\": {}{}.",
            if truncated { "The first " } else { "" },
            n,
            if n == 1 { "" } else { "s" },
            chips
                .iter()
                .take(8)
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            if n > 8 { ", ..." } else { "" }
        ),
    };
    if let Some(family) = built_in {
        summary.push_str(&format!(" {family} chips are built in and need no pack."));
    }
    let mut reply = Reply::new(
        summary,
        ChipMatches {
            chips: chips.clone(),
            truncated,
            searched: places.iter().map(|p| p.display().to_string()).collect(),
        },
    );
    if let Some(first) = chips.first() {
        reply = reply.next(Next::new(
            "session.open",
            match &p.pack {
                Some(pack) => json!({"chip": first.name, "pack": pack}),
                None => json!({"chip": first.name}),
            },
            "Open a session on this chip.",
        ));
    }
    Ok(reply)
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
