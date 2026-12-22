//! mem.*.

use dseg_api::api::Ctx;
use dseg_api::error::{ApiError, ApiResult, ErrorKind};
use dseg_api::methods::mem::{MemData, MemFormat, MemRead, MemWrite, MemWritten};
use dseg_api::reply::{Next, Reply, ResourceRef};
use dseg_api::tier::Tier;
use dseg_api::uri::ResourceUri;
use dseg_api::values::{Addr, Word};
use dseg_engine as engine;
use serde_json::json;

use super::sid;
use crate::convert::{engine_error, hex, unhex};
use crate::session::Ses;
use crate::shared::Shared;

/// Bytes returned inline; longer reads continue as a resource.
const INLINE: u32 = 1024;

/// Most bytes one mem.read may ask for.
const MAX_READ: u32 = 65_536;

/// A hex dump: 16 bytes per line, address first, ASCII beside.
pub(crate) fn dump(address: u64, bytes: &[u8]) -> String {
    let mut out = String::new();
    for (i, chunk) in bytes.chunks(16).enumerate() {
        let at = address + (i * 16) as u64;
        let hexes: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        let ascii: String = chunk
            .iter()
            .map(|b| {
                if b.is_ascii_graphic() || *b == b' ' {
                    char::from(*b)
                } else {
                    '.'
                }
            })
            .collect();
        out.push_str(&format!("{at:08x}: {:<47}  |{ascii}|\n", hexes.join(" ")));
    }
    out
}

/// Bytes as text: printable ASCII, with escapes for the rest.
fn text(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|b| std::ascii::escape_default(*b))
        .map(char::from)
        .collect()
}

/// The name of the memory region holding an address.
fn region_name(ses: &Ses, address: u64) -> Option<String> {
    ses.engine
        .target()
        .memory
        .iter()
        .find(|m| address >= m.start && address < m.start + m.size)
        .map(|m| m.name.clone())
}

/// The address and size of a symbol, by exact name.
pub(crate) fn symbol(ses: &Ses, name: &str) -> ApiResult<(u64, Option<u64>)> {
    let image = ses.require_image("reading memory by symbol")?;
    let (matches, _) = image.symbols.lookup(name, 50);
    let found = matches
        .iter()
        .find(|m| m.name == name)
        .or_else(|| (matches.len() == 1).then(|| &matches[0]))
        .ok_or_else(|| {
            ApiError::new(
                ErrorKind::SymbolNotFound,
                format!("no symbol named `{name}`"),
            )
            .hint(if matches.is_empty() {
                "sym.lookup finds names by pattern, such as \"g_*\".".to_owned()
            } else {
                format!(
                    "Similar names: {}.",
                    matches
                        .iter()
                        .take(5)
                        .map(|m| m.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
        })?;
    Ok((found.address, found.size))
}

pub(crate) async fn read(shared: Shared, _ctx: Ctx, p: MemRead) -> ApiResult<Reply<MemData>> {
    let ses = shared.session(p.session)?;
    let (address, size) = match (&p.address, &p.symbol) {
        (Some(a), None) => (a.0, None),
        (None, Some(s)) => symbol(&ses, s)?,
        _ => return Err(super::one_of("mem.read", "address", "symbol")),
    };
    let wanted = p
        .length
        .unwrap_or_else(|| size.map_or(64, |s| s.min(u64::from(MAX_READ)) as u32));
    if wanted == 0 || wanted > MAX_READ {
        return Err(ApiError::new(
            ErrorKind::TooLarge,
            format!("length is {wanted}; it must be 1 to {MAX_READ}"),
        ));
    }
    let n = wanted.min(INLINE);
    let bytes = ses
        .engine
        .read_memory(address, n as usize)
        .await
        .map_err(engine_error)?;
    let more = (wanted > n).then(|| ResourceRef {
        uri: ResourceUri::Memory {
            session: ses.handle,
            address: Addr(address + u64::from(n)),
            len: wanted - n,
        }
        .to_string(),
        description: format!("The other {} bytes, as a hex dump.", wanted - n),
        size: Some(u64::from(wanted - n)),
    });
    let (data, words) = match p.format {
        MemFormat::Dump => (Some(dump(address, &bytes)), None),
        MemFormat::Hex => (Some(hex(&bytes)), None),
        MemFormat::Text => (Some(text(&bytes)), None),
        MemFormat::Words => (
            None,
            Some(
                bytes
                    .chunks(4)
                    .map(|c| {
                        let mut w = [0u8; 4];
                        w[..c.len()].copy_from_slice(c);
                        Word(u32::from_le_bytes(w))
                    })
                    .collect(),
            ),
        ),
    };
    let region = region_name(&ses, address);
    let mut summary = format!("{n} bytes at {}", Addr(address));
    if let Some(s) = &p.symbol {
        summary.push_str(&format!(" ({s})"));
    }
    if let Some(r) = &region {
        summary.push_str(&format!(" in {r}"));
    }
    if more.is_some() {
        summary.push_str(&format!("; {} more in `more`", wanted - n));
    }
    summary.push('.');
    let mut reply = Reply::new(
        summary,
        MemData {
            address: Addr(address),
            length: n,
            region,
            data,
            words,
            more,
        },
    )
    .with_state(ses.state());
    if p.symbol.is_some() {
        reply = reply.next(Next::new(
            "var.inspect",
            json!({"session": sid(&ses), "expression": p.symbol}),
            "See it decoded with its type.",
        ));
    }
    Ok(reply)
}

pub(crate) async fn write(shared: Shared, ctx: Ctx, p: MemWrite) -> ApiResult<Reply<MemWritten>> {
    let ses = shared.session(p.session)?;
    let address = p.address.0;
    let data = match (&p.hex, &p.words) {
        (Some(h), None) => unhex(h)?,
        (None, Some(w)) => {
            if !address.is_multiple_of(4) {
                return Err(ApiError::invalid_params(format!(
                    "words need a word-aligned address; {} is not",
                    p.address
                )));
            }
            w.iter().flat_map(|w| w.0.to_le_bytes()).collect()
        }
        _ => return Err(super::one_of("mem.write", "hex", "words")),
    };
    if data.is_empty() {
        return Err(ApiError::invalid_params("there is nothing to write"));
    }
    if data.len() > 65_536 {
        return Err(ApiError::new(
            ErrorKind::TooLarge,
            "mem.write takes at most 65536 bytes",
        ));
    }
    let Some(end) = address.checked_add(data.len() as u64) else {
        return Err(ApiError::new(
            ErrorKind::OutOfRange,
            format!(
                "writing {} byte(s) at {} runs past the end of the address space",
                data.len(),
                p.address
            ),
        )
        .hint("chip.info lists the target's memory map."));
    };
    let target = ses.engine.target();
    let guarded: Vec<engine::GuardedRange> = target
        .guarded
        .iter()
        .filter(|g| address < g.start + g.size && g.start < end)
        .cloned()
        .collect();
    if let Some(flash) = target.memory.iter().find(|m| {
        m.kind == engine::MemoryKind::Flash && address < m.start + m.size && m.start < end
    }) && guarded.is_empty()
    {
        return Err(ApiError::new(
            ErrorKind::Unsupported,
            format!(
                "{} is in {} (flash), which memory writes cannot change",
                p.address, flash.name
            ),
        )
        .hint("Program flash with flash.program and a firmware image.")
        .next(Next::new(
            "flash.program",
            json!({"session": sid(&ses)}),
            "Flash the firmware image.",
        )));
    }
    if let Some(range) = guarded.first() {
        if guarded.len() > 1 {
            return Err(ApiError::invalid_params(
                "the write spans several protected ranges; write each one separately",
            ));
        }
        let params = serde_json::to_value(&p).unwrap_or_default();
        let prompt = format!(
            "write {} byte(s) at {} into {}: {}",
            data.len(),
            p.address,
            range.what,
            range.consequence
        );
        shared.confirms.check(
            &ctx,
            "mem.write",
            Tier::Irreversible,
            Some(ses.handle),
            &params,
            prompt,
        )?;
        ses.engine
            .write_memory_guarded(address, data.clone(), range.clone())
            .await
            .map_err(engine_error)?;
    } else {
        ses.engine
            .write_memory(address, data.clone())
            .await
            .map_err(engine_error)?;
    }
    let verified = if p.verify {
        let back = ses
            .engine
            .read_memory(address, data.len())
            .await
            .map_err(engine_error)?;
        Some(back == data)
    } else {
        None
    };
    let mut summary = format!("Wrote {} byte(s) at {}", data.len(), p.address);
    match verified {
        Some(true) => summary.push_str("; read back the same."),
        Some(false) => summary.push_str(
            "; reading back gave different data (a peripheral register, or memory the target changed).",
        ),
        None => summary.push('.'),
    }
    Ok(Reply::new(
        summary,
        MemWritten {
            address: p.address,
            length: data.len() as u32,
            verified,
        },
    )
    .with_state(ses.state()))
}
