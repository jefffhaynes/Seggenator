//! Source-level views of a halted or running core: registers for the unwinder, the call
//! stack with inlined calls, and variables evaluated in a chosen frame.

use std::sync::Arc;

use dbg_api::error::{ApiError, ApiResult, ErrorKind};
use dbg_api::methods::core::{Frame, Variable};
use dbg_api::state::Location;
use dbg_engine as engine;
use dbg_sym::{Inspection, Limits, Unwound, Write};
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

/// Fails unless the unwinder can take `core`'s frames. It knows Cortex-M frames only, so a
/// RISC-V hart is refused rather than unwound wrongly.
pub(crate) fn require_unwindable(ses: &Ses, core: engine::CoreId) -> ApiResult<()> {
    if ses.is_riscv(core) {
        return Err(ApiError::new(
            ErrorKind::Unsupported,
            "call stacks and the locals of RISC-V harts are not supported yet",
        )
        .hint(
            "Read registers and memory directly, inspect global variables, or connect GDB \
             through the GDB server, which unwinds RISC-V stacks itself.",
        ));
    }
    Ok(())
}

/// A halted core's registers, as the unwinder takes them.
pub(crate) async fn registers(ses: &Ses, core: engine::CoreId) -> ApiResult<dbg_sym::Registers> {
    require_unwindable(ses, core)?;
    let values = ses
        .engine
        .read_all_registers(core)
        .await
        .map_err(engine_error)?;
    let mut regs = dbg_sym::Registers::default();
    for v in values {
        regs.set(&v.register.to_string(), v.value as u32);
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
/// running core or a RISC-V hart (whose frames the unwinder cannot take), with globals
/// only.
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
    if ses.is_riscv(core) {
        if frame > 0 {
            require_unwindable(ses, core)?;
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
        Err(e) if globals_only && e.kind == dbg_api::ErrorKind::SymbolNotFound => {
            Err(e.hint(if ses.is_riscv(core) {
                "Only globals and statics can be read on a RISC-V hart for now; connect GDB through the GDB server to see locals and arguments."
            } else {
                "While the core runs only globals and statics can be read; halt it (core.halt) to see locals and arguments."
            }))
        }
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
