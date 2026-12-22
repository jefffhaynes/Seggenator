//! Firmware images: symbols for the session, and whether the target runs them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dseg_api::error::{ApiError, ApiResult};
use dseg_api::methods::session::ImageInfo;
use dseg_api::state::{ImageStatus, Location};
use dseg_api::values::Addr;
use dseg_sym::Symbols;

use crate::convert::sym_error;

/// Most bytes compared with the target when checking whether it runs the image.
const COMPARE_LIMIT: u64 = 256 * 1024;

pub(crate) struct Image {
    pub path: PathBuf,
    pub symbols: Arc<Symbols>,
    pub hash: String,
    pub firmware: Option<Arc<dseg_rtt::elf::Firmware>>,
    /// Each source path of the debug information, by the shortest suffix of it that no
    /// other source path shares, such as "main.c" or "motor/pid.c".
    short_names: HashMap<String, String>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Image")
            .field("path", &self.path)
            .field("hash", &self.hash)
            .finish()
    }
}

/// FNV-1a, 64 bits: a cheap fingerprint to tell images apart.
pub(crate) fn fnv1a(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("fnv1a64:{h:016x}")
}

impl Image {
    /// Reads and indexes an ELF file. Blocks: call it from a blocking task.
    pub fn load(path: &Path) -> ApiResult<Image> {
        let path = if path.is_relative() {
            std::env::current_dir()
                .map(|d| d.join(path))
                .unwrap_or_else(|_| path.to_owned())
        } else {
            path.to_owned()
        };
        let bytes = std::fs::read(&path).map_err(|e| {
            ApiError::invalid_params(format!("could not read {}: {e}", path.display()))
                .hint("The server reads the file, so give a path it can open, preferably absolute.")
        })?;
        let hash = fnv1a(&bytes);
        let firmware = dseg_rtt::elf::Firmware::parse(&bytes).ok().map(Arc::new);
        let symbols = Symbols::parse(bytes).map_err(sym_error)?;
        let short_names = short_names(symbols.files());
        Ok(Image {
            path,
            symbols: Arc::new(symbols),
            hash,
            firmware,
            short_names,
        })
    }

    pub fn info(&self, status: ImageStatus) -> ImageInfo {
        let s = self.symbols.summary();
        ImageInfo {
            path: self.path.display().to_string(),
            hash: self.hash.clone(),
            entry: Addr(s.entry),
            debug_info: s.has_debug_info,
            functions: s.functions as u32,
            variables: s.variables as u32,
            load_size: s.load_size,
            status,
        }
    }

    /// An address with the function, file and line it belongs to, innermost inlined call
    /// first, as far as the image knows them.
    pub fn location(&self, address: u64) -> Location {
        let mut location = Location::address(address);
        if let Some(frame) = self.symbols.frames_at(address).into_iter().next() {
            location.function = frame.function;
            location.file = frame.file.map(|f| self.short_name(&f));
            location.line = frame.line;
        } else if let Some(function) = self.symbols.function_at(address) {
            location.function = Some(function.name.clone());
        }
        location
    }

    /// A source path as locations show it: the shortest suffix no other source shares.
    pub fn short_name(&self, path: &str) -> String {
        self.short_names
            .get(path)
            .cloned()
            .unwrap_or_else(|| path.to_owned())
    }

    /// The source file the image's debug information names by `name`: the exact path, or
    /// the shortest path that ends with it at a directory boundary.
    pub fn source_file(&self, name: &str) -> Option<String> {
        let name = name.replace('\\', "/");
        let mut best: Option<&String> = None;
        for file in self.symbols.files() {
            let path = file.replace('\\', "/");
            let fits =
                path == name || path.ends_with(&format!("/{}", name.trim_start_matches("./")));
            if fits && best.is_none_or(|b| file.len() < b.len()) {
                best = Some(file);
            }
        }
        best.cloned()
    }

    /// Where on disk a source path of the debug information is: the path itself when it
    /// exists, else the path (or its trailing components, for a build machine's absolute
    /// path) under the ELF's directory, its parents, or the current directory.
    pub fn source_on_disk(&self, path: &str) -> Option<PathBuf> {
        let given = Path::new(path);
        if given.is_file() {
            return Some(given.to_owned());
        }
        let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
        let tails: Vec<PathBuf> = if given.is_absolute() {
            (1..=parts.len().min(4))
                .map(|n| parts[parts.len() - n..].iter().collect())
                .collect()
        } else {
            vec![given.to_owned()]
        };
        let mut roots: Vec<PathBuf> = self
            .path
            .ancestors()
            .skip(1)
            .take(4)
            .map(Path::to_owned)
            .collect();
        if let Ok(cwd) = std::env::current_dir() {
            roots.push(cwd);
        }
        roots
            .iter()
            .flat_map(|root| tails.iter().map(move |tail| root.join(tail)))
            .find(|candidate| candidate.is_file())
    }

    /// The image's loadable data, for flashing.
    pub fn flash_image(&self) -> ApiResult<dseg_engine::FlashImage> {
        dseg_engine::FlashImage::from_bytes(self.symbols.bytes())
            .map_err(crate::convert::engine_error)
    }

    /// Compares the image's loadable segments with target memory, up to a limit. An
    /// image that lies entirely in RAM (a program that runs from RAM, as on an STM32N6) is
    /// compared by its functions' code alone: its variables change as it runs.
    pub async fn compare(&self, session: &dseg_engine::Session) -> ImageStatus {
        let segments = self.symbols.summary().segments;
        let memory = &session.target().memory;
        let in_ram = |address: u64, len: u64| {
            memory.iter().any(|r| {
                r.kind == dseg_engine::MemoryKind::Ram
                    && address >= r.start
                    && address + len <= r.start + r.size
            })
        };
        let ram_only = !segments.is_empty()
            && segments
                .iter()
                .all(|s| in_ram(s.address, s.data.len() as u64));
        // (address, bytes) ranges to compare.
        let ranges: Vec<(u64, &[u8])> = if ram_only {
            self.symbols
                .functions()
                .iter()
                .filter(|f| f.size > 0)
                .filter_map(|f| {
                    let segment = segments.iter().find(|s| {
                        f.address >= s.address
                            && f.address + f.size <= s.address + s.data.len() as u64
                    })?;
                    let at = (f.address - segment.address) as usize;
                    Some((f.address, &segment.data[at..at + f.size as usize]))
                })
                .collect()
        } else {
            segments
                .iter()
                .map(|s| (s.address, s.data.as_slice()))
                .collect()
        };
        let mut budget = COMPARE_LIMIT;
        for (start, data) in ranges {
            for (i, chunk) in data.chunks(4096).enumerate() {
                if budget == 0 {
                    return ImageStatus::Matches;
                }
                let address = start + (i * 4096) as u64;
                match session.read_memory(address, chunk.len()).await {
                    Ok(bytes) if bytes == chunk => {}
                    Ok(_) => return ImageStatus::Differs,
                    Err(_) => return ImageStatus::Unchecked,
                }
                budget = budget.saturating_sub(chunk.len() as u64);
            }
        }
        ImageStatus::Matches
    }
}

/// For each path, the shortest run of its last components that no other path ends with.
fn short_names(paths: &[String]) -> HashMap<String, String> {
    let split: Vec<Vec<&str>> = paths
        .iter()
        .map(|p| p.split(['/', '\\']).filter(|c| !c.is_empty()).collect())
        .collect();
    let suffix = |parts: &[&str], n: usize| parts[parts.len().saturating_sub(n)..].join("/");
    let mut names = HashMap::new();
    for (i, parts) in split.iter().enumerate() {
        let mut chosen = paths[i].clone();
        for n in 1..=parts.len() {
            let mine = suffix(parts, n);
            let shared = split
                .iter()
                .enumerate()
                .any(|(j, other)| j != i && paths[j] != paths[i] && suffix(other, n) == mine);
            if !shared {
                chosen = mine;
                break;
            }
        }
        names.insert(paths[i].clone(), chosen);
    }
    names
}

#[cfg(test)]
mod tests {
    #[test]
    fn short_names_are_unique_suffixes() {
        let paths: Vec<String> = ["/fw/src/main.c", "/fw/src/motor/pid.c", "/fw/lib/pid.c"]
            .map(String::from)
            .to_vec();
        let names = super::short_names(&paths);
        assert_eq!(names["/fw/src/main.c"], "main.c");
        assert_eq!(names["/fw/src/motor/pid.c"], "motor/pid.c");
        assert_eq!(names["/fw/lib/pid.c"], "lib/pid.c");
    }

    #[test]
    fn fingerprints_differ() {
        assert_ne!(super::fnv1a(b"a"), super::fnv1a(b"b"));
        assert!(super::fnv1a(b"").starts_with("fnv1a64:"));
    }
}
