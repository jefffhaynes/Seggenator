//! CMSIS-Pack device support.
//!
//! Silicon vendors describe their Arm microcontrollers in CMSIS-Packs: `.pack` files (ZIP
//! archives) holding a pack description (`.pdsc`, XML) with every device's memory map,
//! cores and debug access, and flash algorithms (`.FLM`) that program the device's flash
//! from target RAM. Keil MDK, IAR, pyOCD and probe-rs all program chips this way, and
//! nearly every Cortex-M part has a pack.
//!
//! This crate reads them, so that the engine supports a chip without hand-written code:
//!
//! - [`Library`] finds packs: `.pack` files, unpacked packs and `.pdsc` files given by
//!   path, and the packs installed in the CMSIS pack root that Keil MDK, `cpackget`
//!   and other tools share ([`pack_root`]).
//! - [`Library::find`] turns a device name into a
//!   [`dseg_core::chips::ChipDefinition`]: the memory map, the vendor's
//!   flash algorithms and the core's access port, ready for
//!   [`AttachOptions::definition`](dseg_core::target::AttachOptions::definition).
//! - [`Library::search`] lists the devices whose names match, for people and agents who
//!   do not know the exact part name.
//!
//! [`pdsc`] and [`flm`] read the two file formats; [`archive`] reads the ZIP container.
//!
//! What packs describe and this crate does not use yet: debug sequences (scripts some
//! devices need to unlock or start debug access), SVD files beyond their path, and flash
//! algorithms in IAR's format.

#![warn(missing_docs)]

pub mod archive;
mod error;
pub mod flm;
pub mod pdsc;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dseg_core::chips::ChipDefinition;
use dseg_core::flash::cmsis::CmsisFlashRegion;
use dseg_core::target::{GuardedRange, MemoryKind, MemoryRegion};

pub use error::{Error, Result};
pub use pdsc::{Device, Pack};

use archive::Archive;

/// The environment variable naming the CMSIS pack root, as Arm's tools use it.
pub const PACK_ROOT_VAR: &str = "CMSIS_PACK_ROOT";

/// The CMSIS pack root: `$CMSIS_PACK_ROOT`, or the default that Keil MDK and
/// `cpackget` install packs into (`%LOCALAPPDATA%\Arm\Packs` on Windows,
/// `~/.cache/arm/packs` elsewhere).
pub fn pack_root() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os(PACK_ROOT_VAR).filter(|r| !r.is_empty()) {
        return Some(PathBuf::from(root));
    }
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Arm").join("Packs"))
    } else {
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .filter(|c| !c.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
        Some(cache.join("arm").join("packs"))
    }
}

/// Where a pack's files come from.
#[derive(Debug)]
enum Source {
    /// An unpacked pack: files relative to this directory.
    Dir(PathBuf),
    /// A `.pack` file.
    Zip(Archive),
}

/// An opened pack: its description and access to its files.
#[derive(Debug)]
pub struct PackFile {
    path: PathBuf,
    source: Source,
    pack: Pack,
}

impl PackFile {
    /// Opens a `.pack` file, a `.pdsc` file (whose directory holds the pack's other
    /// files), or a directory holding one `.pdsc` file.
    pub fn open(path: &Path) -> Result<Self> {
        let io = |source| Error::Io {
            path: path.to_owned(),
            source,
        };
        let metadata = std::fs::metadata(path).map_err(io)?;
        let (source, pdsc_path, text) = if metadata.is_dir() {
            let pdsc = pdsc_in(path)?;
            let text = std::fs::read(&pdsc).map_err(|source| Error::Io {
                path: pdsc.clone(),
                source,
            })?;
            (Source::Dir(path.to_owned()), pdsc, text)
        } else if has_extension(path, "pdsc") {
            let dir = path.parent().unwrap_or(Path::new(".")).to_owned();
            let text = std::fs::read(path).map_err(io)?;
            (Source::Dir(dir), path.to_owned(), text)
        } else {
            let archive = Archive::open(path)?;
            let name = archive
                .names()
                .filter(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".pdsc"))
                .min_by_key(|n| n.len())
                .map(str::to_owned)
                .ok_or_else(|| Error::Description {
                    path: path.to_owned(),
                    message: "the pack has no .pdsc file at its top level".into(),
                })?;
            let text = archive.read(&name)?.expect("listed entry");
            (Source::Zip(archive), path.join(&name), text)
        };
        let pack = parse_description(&pdsc_path, &text)?;
        Ok(Self {
            path: path.to_owned(),
            source,
            pack,
        })
    }

    /// The pack's path, as opened.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What the pack description says.
    pub fn pack(&self) -> &Pack {
        &self.pack
    }

    /// Reads a file of the pack, by its path in the pack description.
    pub fn read(&self, file: &str) -> Result<Vec<u8>> {
        let missing = || Error::Missing {
            pack: self.path.clone(),
            file: file.to_owned(),
        };
        match &self.source {
            Source::Zip(archive) => archive.read(file)?.ok_or_else(missing),
            Source::Dir(dir) => {
                let relative = archive::normalise(file);
                let path = dir.join(&relative);
                match std::fs::read(&path) {
                    Ok(data) => Ok(data),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        find_ignoring_case(dir, &relative)
                            .and_then(|p| std::fs::read(p).ok())
                            .ok_or_else(missing)
                    }
                    Err(source) => Err(Error::Io { path, source }),
                }
            }
        }
    }

    /// The chip definition for `device`, a device of this pack, for its processor named
    /// `pname` (or its first processor).
    pub fn definition(&self, device: &Device, pname: Option<&str>) -> Result<ChipDefinition> {
        definition(self, device, pname)
    }
}

fn parse_description(path: &Path, text: &[u8]) -> Result<Pack> {
    let text = String::from_utf8_lossy(text);
    // Some descriptions start with a byte order mark, which XML parsers refuse.
    let text = text.trim_start_matches('\u{FEFF}');
    pdsc::parse(text).map_err(|message| Error::Description {
        path: path.to_owned(),
        message,
    })
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
}

/// The `.pdsc` file at the top of `dir`.
fn pdsc_in(dir: &Path) -> Result<PathBuf> {
    let entries = std::fs::read_dir(dir).map_err(|source| Error::Io {
        path: dir.to_owned(),
        source,
    })?;
    entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && has_extension(p, "pdsc"))
        .min()
        .ok_or_else(|| Error::Description {
            path: dir.to_owned(),
            message: "no .pdsc file in this directory".into(),
        })
}

/// `relative` under `dir`, matching each component without regard to ASCII case.
fn find_ignoring_case(dir: &Path, relative: &str) -> Option<PathBuf> {
    let mut path = dir.to_owned();
    for part in relative.split('/').filter(|p| !p.is_empty()) {
        let entry = std::fs::read_dir(&path)
            .ok()?
            .filter_map(|e| e.ok())
            .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part))?;
        path = entry.path();
    }
    Some(path)
}

/// A device in brief, as [`Library::search`] lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceSummary {
    /// Device or variant name.
    pub name: String,
    /// Silicon vendor.
    pub vendor: String,
    /// Family, such as `STM32F4 Series`.
    pub family: String,
    /// Cores, such as `Cortex-M4`, or `CM7: Cortex-M7` for multi-core devices.
    pub cores: Vec<String>,
    /// Bytes of flash the default algorithms program.
    pub flash: u64,
    /// Bytes of RAM.
    pub ram: u64,
    /// The pack, as `Vendor.Name version`.
    pub pack: String,
}

/// Packs to look devices up in.
#[derive(Clone, Debug, Default)]
pub struct Library {
    /// Packs given by path, searched first, in order.
    explicit: Vec<PathBuf>,
    /// Pack roots and directories to scan.
    roots: Vec<PathBuf>,
}

impl Library {
    /// An empty library.
    pub fn new() -> Self {
        Self::default()
    }

    /// The packs installed in the CMSIS pack root ([`pack_root`]), if there is one.
    pub fn installed() -> Self {
        let mut library = Self::new();
        if let Some(root) = pack_root() {
            library.roots.push(root);
        }
        library
    }

    /// Adds a pack (a `.pack` or `.pdsc` file, or an unpacked pack's directory) or a
    /// directory of packs, such as a pack root, to search before anything added later.
    pub fn add(&mut self, path: impl Into<PathBuf>) {
        let path = path.into();
        let is_pack = path.is_file() || pdsc_in(&path).is_ok();
        if is_pack {
            self.explicit.push(path);
        } else {
            self.roots.push(path);
        }
    }

    /// Whether nothing was added.
    pub fn is_empty(&self) -> bool {
        self.explicit.is_empty() && self.roots.is_empty()
    }

    /// The directories scanned for packs.
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Every pack, explicit ones first, then those found under the roots (the newest
    /// version of each).
    fn locations(&self) -> Vec<PathBuf> {
        let mut out = self.explicit.clone();
        for root in &self.roots {
            out.extend(scan(root));
        }
        out
    }

    /// The chip definition for the device named `name`: a device or variant name as the
    /// pack spells it (case does not matter), a shorter name that only one device
    /// starts with, or a longer one (such as an ordering code) that starts with exactly
    /// one device's name. ST's `x` wildcards in names, as in `STM32F407VGTx`, match any
    /// character. `name:Pname` picks a processor of a multi-core device, such as
    /// `STM32H745XIHx:CM4`.
    pub fn find(&self, name: &str) -> Result<ChipDefinition> {
        let (name, pname) = match name.rsplit_once(':') {
            Some((name, pname)) if !pname.is_empty() => (name, Some(pname)),
            _ => (name, None),
        };
        let wanted = name.trim();
        if wanted.is_empty() {
            return Err(Error::NotFound("no chip name was given".into()));
        }
        let key = prefilter_key(wanted);
        let locations = self.locations();
        let mut best: Option<(Rank, PackFile, usize)> = None;
        let mut ambiguous: Vec<String> = Vec::new();
        for location in &locations {
            if !mentions(location, &key) {
                continue;
            }
            let pack = match PackFile::open(location) {
                Ok(pack) => pack,
                Err(_) if !self.explicit.contains(location) => continue,
                Err(e) => return Err(e),
            };
            let Some((rank, index, others)) = best_match(&pack.pack, wanted) else {
                continue;
            };
            match &best {
                Some((current, ..)) if *current < rank => continue,
                Some((current, ..)) if *current == rank => {
                    ambiguous.push(pack.pack.devices[index].name.clone());
                    ambiguous.extend(others);
                    continue;
                }
                _ => {}
            }
            ambiguous = others;
            best = Some((rank, pack, index));
        }
        let Some((rank, pack, index)) = best else {
            return Err(Error::NotFound(
                self.not_found_message(wanted, locations.len()),
            ));
        };
        if !ambiguous.is_empty() && rank != Rank::Exact {
            let mut candidates = vec![pack.pack.devices[index].name.clone()];
            candidates.extend(ambiguous);
            candidates.sort();
            candidates.dedup();
            if let Some(definition) = one_chip(&pack, &candidates, pname) {
                return Ok(definition);
            }
            candidates.truncate(12);
            return Err(Error::Ambiguous {
                name: wanted.to_owned(),
                candidates,
            });
        }
        let device = pack.pack.devices[index].clone();
        pack.definition(&device, pname)
    }

    fn not_found_message(&self, name: &str, packs: usize) -> String {
        let mut message = format!("no CMSIS-Pack describes \"{name}\"");
        if packs == 0 {
            message.push_str(" (no packs were found");
            if let Some(root) = self.roots.first() {
                message.push_str(&format!(" under {}", root.display()));
            }
            message.push(')');
        } else {
            message.push_str(&format!(" (searched {packs} packs)"));
        }
        if let Some(pack) = self.index_hint(name) {
            message.push_str(&format!(
                ". It is in {pack}, which is not installed: install it with `cpackget add \
                 {}`, or download the .pack file and give its path as a pack (`--pack`)",
                pack.replacen('.', "::", 1)
            ));
        } else {
            message.push_str(
                ". Install the device's pack (`cpackget add Vendor::Pack`), or download its \
                 .pack file from the vendor or https://www.keil.arm.com/devices/ and give its \
                 path as a pack (`--pack`)",
            );
        }
        message
    }

    /// The pack (`Vendor.Name`) that the pack index in a pack root's `.Web` directory says
    /// describes `name`, when the pack is known but not installed.
    fn index_hint(&self, name: &str) -> Option<String> {
        let key = prefilter_key(name);
        for root in &self.roots {
            let Ok(entries) = std::fs::read_dir(root.join(".Web")) else {
                continue;
            };
            for path in entries.filter_map(|e| e.ok().map(|e| e.path())) {
                if !has_extension(&path, "pdsc") || !mentions(&path, &key) {
                    continue;
                }
                let Ok(text) = std::fs::read(&path) else {
                    continue;
                };
                if let Ok(pack) = parse_description(&path, &text)
                    && best_match(&pack, name).is_some()
                {
                    return Some(format!("{}.{}", pack.vendor, pack.name));
                }
            }
        }
        None
    }

    /// Devices whose name contains `query` (ignoring case), at most `limit` of them,
    /// sorted by name. Packs that cannot be read are skipped.
    pub fn search(&self, query: &str, limit: usize) -> Vec<DeviceSummary> {
        let query = query.trim().to_ascii_lowercase();
        let key = prefilter_key(&query);
        let mut found: BTreeMap<String, DeviceSummary> = BTreeMap::new();
        for location in self.locations() {
            if !query.is_empty() && !mentions(&location, &key) {
                continue;
            }
            let Ok(pack) = PackFile::open(&location) else {
                continue;
            };
            for device in &pack.pack.devices {
                let lower = device.name.to_ascii_lowercase();
                if !lower.contains(&query) && rank(&device.name, &query).is_none() {
                    continue;
                }
                found
                    .entry(lower)
                    .or_insert_with(|| summary(&pack.pack, device));
            }
        }
        found.into_values().take(limit).collect()
    }
}

/// The packs under `root`: every `.pdsc` and `.pack` file up to four directories deep,
/// skipping directories whose names start with a dot (a pack root's download cache and
/// index), keeping the newest version where a pack is there more than once.
fn scan(root: &Path) -> Vec<PathBuf> {
    let mut found: BTreeMap<String, (Vec<u64>, PathBuf)> = BTreeMap::new();
    let mut stack = vec![(root.to_owned(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if file_name.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                if depth < 4 {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let (key, version) = if has_extension(&path, "pdsc") {
                // Installed layout: <Vendor>/<Name>/<version>/<Vendor>.<Name>.pdsc.
                let version = dir
                    .file_name()
                    .map(|v| version_key(&v.to_string_lossy()))
                    .unwrap_or_default();
                (file_name.to_ascii_lowercase(), version)
            } else if has_extension(&path, "pack") {
                // Download layout: <Vendor>.<Name>.<version>.pack.
                let stem = file_name[..file_name.len() - 5].to_owned();
                let split = stem
                    .match_indices('.')
                    .map(|(i, _)| i)
                    .find(|&i| stem[i + 1..].starts_with(|c: char| c.is_ascii_digit()));
                match split {
                    Some(i) => (
                        format!("{}.pdsc", stem[..i].to_ascii_lowercase()),
                        version_key(&stem[i + 1..]),
                    ),
                    None => (format!("{}.pdsc", stem.to_ascii_lowercase()), Vec::new()),
                }
            } else {
                continue;
            };
            match found.get(&key) {
                Some((existing, _)) if *existing >= version => {}
                _ => {
                    found.insert(key, (version, path));
                }
            }
        }
    }
    found.into_values().map(|(_, path)| path).collect()
}

/// A version such as `2.17.1` as numbers, for comparing.
fn version_key(version: &str) -> Vec<u64> {
    version
        .split(['.', '-', '+'])
        .map(|part| {
            part.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .unwrap_or(0)
        })
        .collect()
}

/// What a pack's file must contain to be worth parsing when looking for `name`: its
/// first characters, lower-cased (a device name and the names starting with it share
/// them).
fn prefilter_key(name: &str) -> String {
    name.chars()
        .take(6)
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Whether the pack description at `path` (or inside the `.pack` at `path`) mentions
/// `key`. `.pack` files are not opened here and always count.
fn mentions(path: &Path, key: &str) -> bool {
    if key.is_empty() || !has_extension(path, "pdsc") {
        return true;
    }
    match std::fs::read(path) {
        Ok(text) => text
            .to_ascii_lowercase()
            .windows(key.len())
            .any(|w| w == key.as_bytes()),
        Err(_) => true,
    }
}

/// How well a device name matches the name asked for; lower is better.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    /// The same name, ignoring case and `x` wildcards.
    Exact,
    /// The device's name starts with the name asked for.
    Longer,
    /// The name asked for starts with the device's name; fewer extra characters rank
    /// higher.
    Shorter(usize),
}

fn rank(device: &str, wanted: &str) -> Option<Rank> {
    let d: Vec<char> = device.chars().collect();
    let w: Vec<char> = wanted.chars().collect();
    // A lower-case 'x' in a pack's name stands for any character (ST's package and
    // temperature codes), except as the name's first letter.
    let same = |i: usize| d[i].eq_ignore_ascii_case(&w[i]) || (i > 0 && d[i] == 'x');
    let common = d.len().min(w.len());
    if !(0..common).all(same) {
        return None;
    }
    match d.len().cmp(&w.len()) {
        std::cmp::Ordering::Equal => Some(Rank::Exact),
        std::cmp::Ordering::Greater => Some(Rank::Longer),
        // Matching a short device name inside a long one is only plausible for real
        // part names.
        std::cmp::Ordering::Less if d.len() >= 6 => Some(Rank::Shorter(w.len() - d.len())),
        std::cmp::Ordering::Less => None,
    }
}

/// The most devices [`one_chip`] compares.
const MAX_ALIKE: usize = 16;

/// The chip that the devices named `candidates`, all in `pack`, describe when they differ
/// only in name, as the packages of one die do (ST's STM32G071RBTx and STM32G071RBIx):
/// any of their definitions, named after the start their names share. `None` when they
/// differ in anything else, or one of them is not in `pack`.
fn one_chip(pack: &PackFile, candidates: &[String], pname: Option<&str>) -> Option<ChipDefinition> {
    if candidates.len() > MAX_ALIKE {
        return None;
    }
    let shared: String = candidates[0]
        .chars()
        .enumerate()
        .take_while(|&(i, c)| candidates.iter().all(|n| n.chars().nth(i) == Some(c)))
        .map(|(_, c)| c)
        .collect();
    if shared.is_empty() {
        return None;
    }
    let mut chip: Option<ChipDefinition> = None;
    for name in candidates {
        let device = pack.pack.devices.iter().find(|d| &d.name == name)?;
        let definition = renamed(pack.definition(device, pname).ok()?, name, &shared);
        match &chip {
            None => chip = Some(definition),
            Some(c) if *c != definition => return None,
            Some(_) => {}
        }
    }
    chip
}

/// `definition` with the device name `from` replaced by `to` in its name and in the
/// descriptions of its guarded ranges, which name the device.
fn renamed(mut definition: ChipDefinition, from: &str, to: &str) -> ChipDefinition {
    definition.name = definition.name.replacen(from, to, 1);
    for range in &mut definition.guarded {
        range.what = range.what.replace(from, to);
        range.consequence = range.consequence.replace(from, to);
    }
    definition
}

/// The best match for `wanted` in `pack`: its rank, its index, and the names of other
/// devices that match as well (variants of the chosen device excepted).
fn best_match(pack: &Pack, wanted: &str) -> Option<(Rank, usize, Vec<String>)> {
    let mut best: Option<(Rank, usize)> = None;
    for (index, device) in pack.devices.iter().enumerate() {
        if let Some(r) = rank(&device.name, wanted)
            && best.is_none_or(|(b, _)| r < b)
        {
            best = Some((r, index));
        }
    }
    let (best_rank, index) = best?;
    let chosen = &pack.devices[index];
    let family = chosen.parent.as_deref().unwrap_or(&chosen.name);
    let others: Vec<String> = pack
        .devices
        .iter()
        .enumerate()
        .filter(|&(i, d)| {
            i != index
                && rank(&d.name, wanted) == Some(best_rank)
                && d.parent.as_deref() != Some(family)
                && d.name != family
        })
        .map(|(_, d)| d.name.clone())
        .collect();
    // Several variants of one device match a shorter name: the device itself stands
    // for them all.
    if best_rank == Rank::Longer
        && let Some(parent) = &chosen.parent
        && let Some(parent_index) = pack.devices.iter().position(|d| &d.name == parent)
        && others.is_empty()
    {
        return Some((best_rank, parent_index, others));
    }
    Some((best_rank, index, others))
}

fn summary(pack: &Pack, device: &Device) -> DeviceSummary {
    let multi = device.processors.len() > 1;
    let cores = device
        .processors
        .iter()
        .map(|p| {
            if multi {
                format!("{}: {}", p.pname, p.core)
            } else {
                p.core.clone()
            }
        })
        .collect();
    let first = device
        .processors
        .first()
        .map(|p| p.pname.as_str())
        .unwrap_or("");
    let belongs = |pname: &str| pname.is_empty() || pname == first;
    DeviceSummary {
        name: device.name.clone(),
        vendor: device.vendor.clone(),
        family: device.family.clone(),
        cores,
        flash: chosen_algorithms(device, first)
            .iter()
            .map(|a| a.size)
            .sum(),
        ram: device
            .memories
            .iter()
            .filter(|m| m.is_ram() && m.alias.is_none() && belongs(&m.pname))
            .map(|m| m.size)
            .sum(),
        pack: pack.id(),
    }
}

/// Cores the engine can debug, by the names `dseg_core` gives them.
const KNOWN_CORES: &[&str] = &[
    "Cortex-M0",
    "Cortex-M0+",
    "Cortex-M1",
    "Cortex-M3",
    "Cortex-M4",
    "Cortex-M7",
    "Cortex-M23",
    "Cortex-M33",
    "Cortex-M35P",
    "Cortex-M52",
    "Cortex-M55",
    "Cortex-M85",
];

/// Whether an algorithm writes memory whose writes cannot be undone: option bytes
/// (which can lock the debug port) or one-time programmable memory. Packs give such
/// algorithms with `default="0"`, and their names say what they are.
fn guarded_kind(file: &str) -> Option<(&'static str, &'static str)> {
    let stem = file
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(file)
        .to_ascii_uppercase();
    let words: Vec<&str> = stem
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if words.iter().any(|w| matches!(*w, "OTP")) {
        Some((
            "one-time programmable memory",
            "Bits written to one-time programmable memory can never be erased.",
        ))
    } else if words
        .iter()
        .any(|w| matches!(*w, "OPT" | "OPTION" | "OPTIONBYTES" | "OB"))
    {
        Some((
            "option bytes",
            "Option bytes set read protection and debug access; some settings lock the \
             debug port for good.",
        ))
    } else {
        None
    }
}

/// The algorithms used for `pname`: the default ones, or when the pack marks none as
/// default, every one that does not write option bytes or OTP memory. Algorithms in
/// IAR's format are skipped.
fn chosen_algorithms<'a>(device: &'a Device, pname: &str) -> Vec<&'a pdsc::Algorithm> {
    let usable: Vec<&pdsc::Algorithm> = device
        .algorithms
        .iter()
        .filter(|a| a.pname.is_empty() || a.pname.eq_ignore_ascii_case(pname))
        .filter(|a| {
            a.style
                .as_deref()
                .is_none_or(|s| s.eq_ignore_ascii_case("Keil") || s.eq_ignore_ascii_case("CMSIS"))
        })
        .collect();
    if usable.iter().any(|a| a.default) {
        usable.into_iter().filter(|a| a.default).collect()
    } else {
        usable
            .into_iter()
            .filter(|a| guarded_kind(&a.file).is_none())
            .collect()
    }
}

fn definition(pack: &PackFile, device: &Device, pname: Option<&str>) -> Result<ChipDefinition> {
    let processor = match pname {
        Some(wanted) => device
            .processors
            .iter()
            .find(|p| p.pname.eq_ignore_ascii_case(wanted))
            .ok_or_else(|| {
                let names: Vec<&str> = device.processors.iter().map(|p| p.pname.as_str()).collect();
                Error::NotFound(format!(
                    "{} has no processor named {wanted}; its processors are {}",
                    device.name,
                    names.join(", ")
                ))
            })?,
        None => device.processors.first().ok_or_else(|| {
            Error::Unsupported(format!("{} has no processor description", device.name))
        })?,
    };
    let pname = processor.pname.as_str();
    let belongs = |p: &str| p.is_empty() || p.eq_ignore_ascii_case(pname);
    let core = KNOWN_CORES
        .iter()
        .find(|c| c.eq_ignore_ascii_case(&processor.core))
        .map(|c| (*c).to_owned());
    let core_upper = processor.core.to_ascii_uppercase();
    if core.is_none() && (core_upper.starts_with("CORTEX-A") || core_upper.starts_with("CORTEX-R"))
    {
        return Err(Error::Unsupported(format!(
            "{} is a {} part; only Cortex-M cores are supported",
            device.name, processor.core
        )));
    }

    let memories: Vec<&pdsc::Memory> = device
        .memories
        .iter()
        .filter(|m| belongs(&m.pname))
        .collect();
    let mut flash_algorithms = Vec::new();
    let mut memory = Vec::new();
    for algorithm in chosen_algorithms(device, pname) {
        let data = pack.read(&algorithm.file)?;
        let parsed = flm::parse(&data).map_err(|message| Error::Algorithm {
            name: algorithm.file.clone(),
            message,
        })?;
        let (start, size) = (to_u32(algorithm.start)?, to_u32(algorithm.size)?);
        let (ram_start, ram_size) = match algorithm.ram {
            Some((start, size)) => (to_u32(start)?, to_u32(size)?),
            None => default_ram(&memories).ok_or_else(|| {
                Error::Unsupported(format!(
                    "{} gives no RAM for its flash algorithm {}",
                    device.name, algorithm.file
                ))
            })?,
        };
        let name = memories
            .iter()
            .find(|m| {
                !m.is_ram() && m.start <= algorithm.start && algorithm.start < m.start + m.size
            })
            .map_or_else(|| parsed.name.clone(), |m| m.name.clone());
        memory.extend(parsed.regions(&name, start, size));
        flash_algorithms.push(CmsisFlashRegion {
            start,
            size,
            algorithm: Arc::new(parsed),
            ram_start,
            ram_size,
        });
    }
    // Memory elements outside the algorithms' reach keep their own kind.
    for m in &memories {
        let kind = if m.is_peripheral() {
            MemoryKind::Peripheral
        } else if m.is_ram() {
            MemoryKind::Ram
        } else if m.name.to_ascii_uppercase().contains("ROM") && !m.name.starts_with("IROM") {
            MemoryKind::Rom
        } else {
            MemoryKind::Flash
        };
        for (start, size) in uncovered(m.start, m.size, &flash_algorithms) {
            memory.push(MemoryRegion::new(&m.name, kind, start, size));
        }
    }
    memory.sort_by_key(|r| (r.start, r.size));

    let guarded = device
        .algorithms
        .iter()
        .filter(|a| belongs(&a.pname))
        .filter_map(|a| {
            let (what, consequence) = guarded_kind(&a.file)?;
            Some(GuardedRange {
                start: a.start,
                size: a.size,
                what: format!("{} {what} ({})", device.name, a.file),
                consequence: consequence.to_owned(),
            })
        })
        .collect();

    let debug = device
        .debugs
        .iter()
        .rev()
        .find(|d| belongs(&d.pname))
        .cloned()
        .unwrap_or_default();
    let access_port = debug.ap.or_else(|| {
        let apid = debug.apid?;
        device
            .access_ports
            .iter()
            .find(|(id, _)| *id == apid)
            .map(|(_, index)| *index)
    });
    let name = if device.processors.len() > 1 {
        format!("{}:{}", device.name, processor.pname)
    } else {
        device.name.clone()
    };
    Ok(ChipDefinition {
        name,
        vendor: Some(device.vendor.clone()).filter(|v| !v.is_empty()),
        core,
        access_port,
        memory,
        guarded,
        flash_algorithms,
        source: format!("CMSIS-Pack {}", pack.pack.id()),
    })
}

fn to_u32(value: u64) -> Result<u32> {
    u32::try_from(value)
        .map_err(|_| Error::Unsupported(format!("{value:#x} lies beyond the 32-bit address space")))
}

/// The RAM a flash algorithm uses when the pack names none: the first default RAM
/// region that is not an alias, else the first RAM region.
fn default_ram(memories: &[&pdsc::Memory]) -> Option<(u32, u32)> {
    let ram: Vec<&&pdsc::Memory> = memories.iter().filter(|m| m.is_ram()).collect();
    let chosen = ram
        .iter()
        .find(|m| m.default && m.alias.is_none())
        .or_else(|| ram.first())?;
    Some((
        u32::try_from(chosen.start).ok()?,
        u32::try_from(chosen.size).ok()?,
    ))
}

/// The parts of `[start, start + size)` that no algorithm region covers.
fn uncovered(start: u64, size: u64, regions: &[CmsisFlashRegion]) -> Vec<(u64, u64)> {
    let mut parts = vec![(start, start + size)];
    for region in regions {
        let (a, b) = (
            u64::from(region.start),
            u64::from(region.start) + u64::from(region.size),
        );
        parts = parts
            .into_iter()
            .flat_map(|(s, e)| {
                if b <= s || a >= e {
                    vec![(s, e)]
                } else {
                    let mut kept = Vec::new();
                    if s < a {
                        kept.push((s, a));
                    }
                    if b < e {
                        kept.push((b, e));
                    }
                    kept
                }
            })
            .collect();
    }
    parts.into_iter().map(|(s, e)| (s, e - s)).collect()
}

#[cfg(test)]
mod tests;
