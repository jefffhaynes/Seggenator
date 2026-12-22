//! Source-level views of a halted or running core: registers for the unwinder, the call
//! stack with inlined calls, and variables evaluated in a chosen frame.

use std::sync::Arc;

use dseg_api::error::{ApiError, ApiResult};
use dseg_api::methods::core::{Frame, Variable};
use dseg_api::state::Location;
use dseg_engine as engine;
use dseg_sym::{Inspection, Limits, Unwound, Write};
use serde_json::Value;

use crate::convert::{engine_error, sym_error};
use crate::image::Image;
use crate::session::Ses;
use crate::target_mem::TargetMemory;

/// Runs blocking work (symbol evaluation reading target memory) off the async threads.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> ApiResult<T> + Send + 'static,
) -> ApiResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| ApiError::internal(format!("a worker thread failed: {e}")))?
}

/// The register set of `core`, as the symbol layer names it.
pub(crate) fn core_arch(ses: &Ses, core: engine::CoreId) -> dseg_sym::Arch {
    let target = ses.engine.target();
    match target
        .cores
        .get(usize::from(core.0))
        .map(|c| c.arch.as_str())
    {
        Some("rv32") => dseg_sym::Arch::RiscV32,
        Some("rv64") => dseg_sym::Arch::RiscV64,
        _ => dseg_sym::Arch::CortexM,
    }
}

/// Fails unless `image` is built for `core`'s architecture, which unwinding its stack
/// and reading its locals need.
pub(crate) fn require_matching_image(
    ses: &Ses,
    image: &Image,
    core: engine::CoreId,
) -> ApiResult<()> {
    let (ours, theirs) = (core_arch(ses, core), image.symbols.arch());
    if ours == theirs {
        return Ok(());
    }
    let name = |arch: dseg_sym::Arch| match arch {
        dseg_sym::Arch::CortexM => "Cortex-M",
        dseg_sym::Arch::RiscV32 => "32-bit RISC-V",
        dseg_sym::Arch::RiscV64 => "64-bit RISC-V",
    };
    Err(ApiError::invalid_params(format!(
        "the loaded image is built for {}, but core {} is {}",
        name(theirs),
        core.0,
        name(ours)
    ))
    .hint("Load the ELF file of the firmware this core runs with session.load_image."))
}

/// A halted core's registers, as the unwinder takes them.
pub(crate) async fn registers(ses: &Ses, core: engine::CoreId) -> ApiResult<dseg_sym::Registers> {
    let values = ses
        .engine
        .read_all_registers(core)
        .await
        .map_err(engine_error)?;
    let mut regs = dseg_sym::Registers::new(core_arch(ses, core));
    for v in values {
        regs.set(&v.register.to_string(), v.value);
    }
    Ok(regs)
}

/// One source-level frame: a physical frame of the unwound stack, and which of the calls
/// inlined at its address (0 is the innermost).
#[derive(Clone, Debug)]
pub(crate) struct SourceFrame {
    pub physical: usize,
    pub inline: usize,
    pub location: Location,
    pub inlined: bool,
    pub interrupted_by: Option<String>,
}

/// The unwound stack as source-level frames, innermost first.
pub(crate) fn source_frames(image: &Image, unwound: &Unwound) -> Vec<SourceFrame> {
    let mut out = Vec::new();
    for (physical, frame) in unwound.frames.iter().enumerate() {
        let inline = image.symbols.frames_at(frame.lookup_pc);
        if inline.is_empty() {
            out.push(SourceFrame {
                physical,
                inline: 0,
                location: image.location(frame.pc),
                inlined: false,
                interrupted_by: frame.interrupted_by.clone(),
            });
            continue;
        }
        for (i, f) in inline.into_iter().enumerate() {
            out.push(SourceFrame {
                physical,
                inline: i,
                location: Location {
                    address: frame.pc.into(),
                    function: f.function,
                    file: f.file.map(|p| image.short_name(&p)),
                    line: f.line,
                },
                inlined: f.inlined,
                interrupted_by: if i == 0 {
                    frame.interrupted_by.clone()
                } else {
                    None
                },
            });
        }
    }
    out
}

/// A halted core's stack, unwound through `physical` frames at most (0 for no limit).
pub(crate) async fn unwind(
    ses: &Arc<Ses>,
    image: &Arc<Image>,
    core: engine::CoreId,
    physical: usize,
) -> ApiResult<Unwound> {
    require_matching_image(ses, image, core)?;
    let regs = registers(ses, core).await?;
    let image = image.clone();
    let session = ses.engine.clone();
    blocking(move || {
        let mut mem = TargetMemory::new(&session);
        Ok(image.symbols.unwind(&regs, &mut mem, physical))
    })
    .await
}

/// Limits for locals listed in a backtrace, which must stay small.
pub(crate) const BACKTRACE_LOCALS: Limits = Limits {
    max_depth: 1,
    max_elements: 4,
    max_string: 40,
};

/// The call stack of a halted core as the API reports it, with locals if asked.
pub(crate) async fn backtrace(
    ses: &Arc<Ses>,
    image: &Arc<Image>,
    core: engine::CoreId,
    max_frames: usize,
    locals: bool,
) -> ApiResult<(Vec<Frame>, Unwound)> {
    let unwound = unwind(ses, image, core, max_frames).await?;
    let image = image.clone();
    let session = ses.engine.clone();
    blocking(move || {
        let mut mem = TargetMemory::new(&session);
        let frames = source_frames(&image, &unwound)
            .into_iter()
            .take(if max_frames == 0 {
                usize::MAX
            } else {
                max_frames
            })
            .enumerate()
            .map(|(index, f)| Frame {
                index: index as u32,
                locals: locals.then(|| {
                    image
                        .symbols
                        .locals(
                            &unwound.frames[f.physical],
                            f.inline,
                            &mut mem,
                            BACKTRACE_LOCALS,
                        )
                        .into_iter()
                        .map(|l| Variable {
                            name: l.name,
                            type_name: l.type_name,
                            value: l.value,
                            location: l.location,
                        })
                        .collect()
                }),
                location: f.location,
                inlined: f.inlined,
                interrupted_by: f.interrupted_by,
            })
            .collect();
        Ok((frames, unwound))
    })
    .await
}

/// Where to evaluate an expression: in source frame `frame` of a halted core, or, for a
/// running core, with globals only.
async fn frame_for(
    ses: &Arc<Ses>,
    image: &Arc<Image>,
    core: engine::CoreId,
    frame: u32,
) -> ApiResult<Option<(Unwound, usize, usize)>> {
    if !ses.is_halted(core) {
        if frame > 0 {
            return Err(ses.must_halt(core, "reading another frame's variables"));
        }
        return Ok(None);
    }
    let unwound = unwind(ses, image, core, frame as usize + 1).await?;
    let frames = source_frames(image, &unwound);
    let Some(f) = frames.get(frame as usize) else {
        return Err(ApiError::invalid_params(format!(
            "the stack has {} frame{}; frame {frame} does not exist",
            frames.len(),
            if frames.len() == 1 { "" } else { "s" }
        ))
        .hint("Frames are numbered from 0, the innermost; core.backtrace lists them."));
    };
    let (physical, inline) = (f.physical, f.inline);
    Ok(Some((unwound, physical, inline)))
}

/// Evaluates an expression on the target.
pub(crate) async fn inspect(
    ses: &Arc<Ses>,
    core: engine::CoreId,
    expression: String,
    frame: u32,
    limits: Limits,
) -> ApiResult<Inspection> {
    let image = ses.require_image("reading variables by name")?;
    let place = frame_for(ses, &image, core, frame).await?;
    let globals_only = place.is_none();
    let session = ses.engine.clone();
    let result = blocking(move || {
        let mut mem = TargetMemory::new(&session);
        let at = place
            .as_ref()
            .map(|(u, physical, inline)| (&u.frames[*physical], *inline));
        image
            .symbols
            .inspect(&expression, at, &mut mem, limits)
            .map_err(sym_error)
    })
    .await;
    match result {
        Err(e) if globals_only && e.kind == dseg_api::ErrorKind::SymbolNotFound => Err(e.hint(
            "While the core runs only globals and statics can be read; halt it (core.halt) to see locals and arguments.",
        )),
        other => other,
    }
}

/// Checks and encodes a variable write without performing it.
pub(crate) async fn prepare_write(
    ses: &Arc<Ses>,
    core: engine::CoreId,
    expression: String,
    frame: u32,
    value: Value,
) -> ApiResult<Write> {
    let image = ses.require_image("writing variables by name")?;
    let place = frame_for(ses, &image, core, frame).await?;
    let session = ses.engine.clone();
    blocking(move || {
        let mut mem = TargetMemory::new(&session);
        let at = place
            .as_ref()
            .map(|(u, physical, inline)| (&u.frames[*physical], *inline));
        image
            .symbols
            .prepare_write(&expression, at, &mut mem, &value)
            .map_err(sym_error)
    })
    .await
}

/// A value as one short line, for summaries.
pub(crate) fn brief(value: &Value) -> String {
    let text = match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    if text.chars().count() > 120 {
        let cut: String = text.chars().take(117).collect();
        format!("{cut}...")
    } else {
        text
    }
}

/// "in motor_step at main.c:53" when the address is in a known function or
/// line, "at 0x08000120" when it is a bare address.
pub(crate) fn whereabouts(l: &Location) -> String {
    if l.function.is_some() || l.file.is_some() {
        format!("in {l}")
    } else {
        format!("at {l}")
    }
}
