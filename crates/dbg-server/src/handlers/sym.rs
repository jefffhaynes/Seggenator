//! var.* and sym.*.

use dbg_api::api::Ctx;
use dbg_api::error::{ApiError, ApiResult, ErrorKind};
use dbg_api::methods::sym::{SourceLines, SymLookup, SymSource, SymbolInfo, Symbols};
use dbg_api::methods::var::{Inspected, VarInspect, VarSet, VarWritten};
use dbg_api::reply::{Next, Reply};
use dbg_api::state::Location;
use dbg_api::values::Addr;
use dbg_engine as engine;
use dbg_sym::{Limits, WriteTarget};
use serde_json::json;

use super::sid;
use crate::convert::engine_error;
use crate::shared::Shared;
use crate::symbolic::{blocking, brief};

pub(crate) async fn inspect(
    shared: Shared,
    _ctx: Ctx,
    p: VarInspect,
) -> ApiResult<Reply<Inspected>> {
    let ses = shared.session(p.session)?;
    let core = ses.core(p.core)?;
    let limits = Limits {
        max_depth: p.max_depth.clamp(1, 8),
        max_elements: p.max_elements.clamp(1, 256),
        ..Limits::default()
    };
    let v = crate::symbolic::inspect(&ses, core, p.expression.clone(), p.frame, limits).await?;
    let mut summary = format!("{} = {} ({})", v.expression, brief(&v.value), v.type_name);
    if v.truncated {
        summary.push_str("; truncated, raise max_depth or max_elements for more");
    }
    summary.push('.');
    let mut reply = Reply::new(
        summary,
        Inspected {
            expression: v.expression.clone(),
            type_name: v.type_name,
            value: v.value,
            address: v.address.map(Addr),
            size: v.size.unwrap_or(0),
            truncated: v.truncated,
            note: v.location,
        },
    )
    .with_state(ses.state());
    reply = reply.next(Next::new(
        "core.run_until",
        json!({"session": sid(&ses), "until": [{"variable": {"expression": v.expression, "test": {"changes": true}}}]}),
        "Run until it changes.",
    ));
    Ok(reply)
}

pub(crate) async fn set(shared: Shared, _ctx: Ctx, p: VarSet) -> ApiResult<Reply<VarWritten>> {
    let ses = shared.session(p.session)?;
    let core = ses.core(p.core)?;
    let write =
        crate::symbolic::prepare_write(&ses, core, p.expression.clone(), p.frame, p.value.clone())
            .await?;
    match &write.target {
        WriteTarget::Memory { address, bytes } => {
            let end = address + bytes.len() as u64;
            let target = ses.engine.target();
            if let Some(flash) = target.memory.iter().find(|m| {
                m.kind == engine::MemoryKind::Flash && *address < m.start + m.size && m.start < end
            }) {
                return Err(ApiError::new(
                    ErrorKind::Unsupported,
                    format!(
                        "`{}` is in {} (flash, at {}), so it is constant at run time",
                        write.expression,
                        flash.name,
                        Addr(*address)
                    ),
                )
                .hint("Change it in the source and flash the firmware again."));
            }
            if target
                .guarded
                .iter()
                .any(|g| *address < g.start + g.size && g.start < end)
            {
                return Err(ApiError::new(
                    ErrorKind::PolicyDenied,
                    format!("`{}` lies in a protected range", write.expression),
                )
                .hint("Write protected ranges with mem.write, which asks a person to confirm."));
            }
            ses.engine
                .write_memory(*address, bytes.clone())
                .await
                .map_err(engine_error)?;
        }
        WriteTarget::Register { name, value } => {
            if p.frame != 0 {
                return Err(ApiError::new(
                    ErrorKind::Unsupported,
                    format!(
                        "`{}` lives in register {name} in frame {}, which only frame 0 can write",
                        write.expression, p.frame
                    ),
                ));
            }
            if !ses.is_halted(core) {
                return Err(ses.must_halt(core, "writing a register variable"));
            }
            let register: engine::Register = name
                .parse()
                .map_err(|_| ApiError::internal(format!("unknown register {name}")))?;
            ses.engine
                .write_register(core, register, u64::from(*value))
                .await
                .map_err(engine_error)?;
        }
    }
    let after =
        crate::symbolic::inspect(&ses, core, p.expression.clone(), p.frame, Limits::default())
            .await;
    let new = after.map(|v| v.value).unwrap_or(p.value);
    Ok(Reply::new(
        format!(
            "{} was {}, now {} ({}).",
            write.expression,
            brief(&write.old),
            brief(&new),
            write.type_name
        ),
        VarWritten {
            expression: write.expression,
            type_name: write.type_name,
            old: write.old,
            new,
        },
    )
    .with_state(ses.state()))
}

pub(crate) async fn lookup(shared: Shared, _ctx: Ctx, p: SymLookup) -> ApiResult<Reply<Symbols>> {
    let ses = shared.session(p.session)?;
    let image = ses.require_image("looking up symbols")?;
    let limit = p.limit.clamp(1, 100) as usize;
    let query = p.query.clone();
    let lookup_image = image.clone();
    let (found, truncated) =
        blocking(move || Ok(lookup_image.symbols.lookup(&query, limit))).await?;
    let matches: Vec<SymbolInfo> = found
        .into_iter()
        .map(|m| SymbolInfo {
            location: Location {
                address: Addr(m.address),
                function: (m.kind == dbg_sym::SymbolKind::Line)
                    .then(|| image.symbols.function_at(m.address).map(|f| f.name.clone()))
                    .flatten(),
                file: m.file.as_ref().map(|f| image.short_name(f)),
                line: m.line,
            },
            name: m.name,
            kind: m.kind.as_str().into(),
            size: m.size,
            type_name: m.type_name,
        })
        .collect();
    let summary = match matches.len() {
        0 => format!("Nothing matches {:?}.", p.query),
        n => {
            let shown: Vec<String> = matches
                .iter()
                .take(5)
                .map(|m| match (&m.location.file, m.location.line) {
                    (Some(f), Some(l)) => format!("{} ({}, {f}:{l})", m.name, m.kind),
                    _ => format!("{} ({}, {})", m.name, m.kind, m.location.address),
                })
                .collect();
            format!(
                "{n}{} match{} for {:?}: {}{}.",
                if truncated { "+" } else { "" },
                if n == 1 { "" } else { "es" },
                p.query,
                shown.join(", "),
                if n > 5 { ", ..." } else { "" }
            )
        }
    };
    let mut reply = Reply::new(summary, Symbols { matches, truncated }).with_state(ses.state());
    if let Some(first) = reply.data.matches.first() {
        let next = if first.kind == "variable" {
            Next::new(
                "var.inspect",
                json!({"session": sid(&ses), "expression": first.name}),
                "Read its value.",
            )
        } else {
            Next::new(
                "breakpoint.set",
                json!({"session": sid(&ses), "location": first.name}),
                "Stop there.",
            )
        };
        reply = reply.next(next);
    }
    Ok(reply)
}

/// Most lines one sym.source call returns.
const MAX_SOURCE_LINES: u32 = 200;

pub(crate) async fn source(
    shared: Shared,
    _ctx: Ctx,
    p: SymSource,
) -> ApiResult<Reply<SourceLines>> {
    let ses = shared.session(p.session)?;
    let image = ses.require_image("reading source files")?;
    let Some(path) = image.source_file(&p.file) else {
        return Err(ApiError::not_found(format!(
            "the image's debug information names no source file {:?}",
            p.file
        ))
        .hint("Name a file as locations do, such as \"main.c\" or \"motor/pid.c\"."));
    };
    let from = p.from_line.max(1);
    let to = p.to_line.unwrap_or(from + 49).max(from);
    if to - from + 1 > MAX_SOURCE_LINES {
        return Err(ApiError::new(
            ErrorKind::TooLarge,
            format!(
                "that is {} lines; read at most {MAX_SOURCE_LINES} per call",
                to - from + 1
            ),
        ));
    }
    let Some(on_disk) = image.source_on_disk(&path) else {
        return Err(ApiError::not_found(format!(
            "{path} is not on this machine: it is not at that path, nor under the ELF's directory"
        ))
        .hint("Run the server where the sources are, keeping the ELF in the build tree."));
    };
    let read_path = on_disk.clone();
    let text = blocking(move || {
        std::fs::read(&read_path)
            .map_err(|e| ApiError::not_found(format!("cannot read {}: {e}", read_path.display())))
    })
    .await?;
    let text = String::from_utf8_lossy(&text);
    let all: Vec<&str> = text.lines().collect();
    let total = all.len() as u32;
    let lines: Vec<String> = all
        .iter()
        .skip(from as usize - 1)
        .take((to - from + 1) as usize)
        .map(|l| (*l).to_owned())
        .collect();
    let last = from + lines.len() as u32 - 1;
    let more = last < total;
    let name = image.short_name(&path);
    let summary = if lines.is_empty() {
        format!("{name} has {total} lines; none from line {from}.")
    } else {
        format!("{name}, lines {from} to {last} of {total}.")
    };
    Ok(Reply::new(
        summary,
        SourceLines {
            path: on_disk.display().to_string(),
            from_line: from,
            lines,
            total_lines: total,
            more,
        },
    )
    .with_state(ses.state()))
}
