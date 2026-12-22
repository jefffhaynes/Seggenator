//! Reading files out of a `.pack` file, which is a ZIP archive.
//!
//! Only what packs use is supported: stored and deflated entries, with the ZIP64 end of
//! central directory record for archives of many files. Entries are read on demand, so a
//! large pack costs only its directory and the files asked for.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::{Error, Result};

const EOCD_SIGNATURE: u32 = 0x0605_4B50;
const ZIP64_LOCATOR_SIGNATURE: u32 = 0x0706_4B50;
const ZIP64_EOCD_SIGNATURE: u32 = 0x0606_4B50;
const CENTRAL_SIGNATURE: u32 = 0x0201_4B50;
const LOCAL_SIGNATURE: u32 = 0x0403_4B50;

/// The end of central directory record is 22 bytes plus a comment of up to 64 KiB.
const EOCD_SEARCH: u64 = 22 + 0xFFFF;

/// Largest entry this reader inflates, as a guard against corrupt sizes.
const MAX_ENTRY: u64 = 256 * 1024 * 1024;

/// One file in the archive.
#[derive(Clone, Debug)]
struct Entry {
    name: String,
    method: u16,
    crc: u32,
    compressed: u64,
    size: u64,
    local_header: u64,
}

/// A ZIP archive opened for reading entries.
#[derive(Debug)]
pub struct Archive {
    path: PathBuf,
    entries: Vec<Entry>,
}

impl Archive {
    /// Reads the archive's directory.
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path).map_err(|source| Error::Io {
            path: path.to_owned(),
            source,
        })?;
        let entries = read_directory(&mut file).map_err(|e| e.into_error(path))?;
        Ok(Self {
            path: path.to_owned(),
            entries,
        })
    }

    /// The archive's path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Names of the files in the archive, with `/` separators.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.name.as_str())
    }

    /// Reads the file `name` (with `/` separators). An exact match wins; otherwise the
    /// name is matched ignoring ASCII case and `\` versus `/`, as packs written on
    /// Windows sometimes need. Returns `None` if there is no such file.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let wanted = normalise(name);
        let entry = self.entries.iter().find(|e| e.name == name).or_else(|| {
            self.entries
                .iter()
                .find(|e| normalise(&e.name).eq_ignore_ascii_case(&wanted))
        });
        let Some(entry) = entry else {
            return Ok(None);
        };
        let mut file = File::open(&self.path).map_err(|source| Error::Io {
            path: self.path.clone(),
            source,
        })?;
        read_entry(&mut file, entry)
            .map(Some)
            .map_err(|e| e.into_error(&self.path))
    }
}

/// A path within a pack, with `/` separators and no leading `./`.
pub(crate) fn normalise(name: &str) -> String {
    let name = name.replace('\\', "/");
    let mut name = name.as_str();
    while let Some(rest) = name.strip_prefix("./") {
        name = rest;
    }
    name.trim_start_matches('/').to_owned()
}

/// A reading failure before the archive's path is attached.
enum Failure {
    Io(std::io::Error),
    Format(String),
}

impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        Failure::Io(e)
    }
}

impl Failure {
    fn into_error(self, path: &Path) -> Error {
        match self {
            Failure::Io(source) => Error::Io {
                path: path.to_owned(),
                source,
            },
            Failure::Format(message) => Error::Archive {
                path: path.to_owned(),
                message,
            },
        }
    }
}

fn format<T>(message: impl Into<String>) -> std::result::Result<T, Failure> {
    Err(Failure::Format(message.into()))
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().expect("eight bytes"))
}

fn read_directory(file: &mut File) -> std::result::Result<Vec<Entry>, Failure> {
    let len = file.seek(SeekFrom::End(0))?;
    let tail_len = len.min(EOCD_SEARCH);
    let tail_start = len - tail_len;
    let mut tail = vec![0; tail_len as usize];
    file.seek(SeekFrom::Start(tail_start))?;
    file.read_exact(&mut tail)?;
    let Some(eocd) = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| u32_at(&tail, i) == EOCD_SIGNATURE)
    else {
        return format("not a ZIP archive (no end of central directory record)");
    };
    let mut count = u64::from(u16_at(&tail, eocd + 10));
    let mut directory_len = u64::from(u32_at(&tail, eocd + 12));
    let mut directory_start = u64::from(u32_at(&tail, eocd + 16));
    if count == 0xFFFF || directory_len == 0xFFFF_FFFF || directory_start == 0xFFFF_FFFF {
        // ZIP64: the locator sits just before the end of central directory record.
        let locator = eocd
            .checked_sub(20)
            .filter(|&at| u32_at(&tail, at) == ZIP64_LOCATOR_SIGNATURE);
        let Some(locator) = locator else {
            return format("ZIP64 archive without a ZIP64 locator");
        };
        let record_at = u64_at(&tail, locator + 8);
        let mut record = [0u8; 56];
        file.seek(SeekFrom::Start(record_at))?;
        file.read_exact(&mut record)?;
        if u32_at(&record, 0) != ZIP64_EOCD_SIGNATURE {
            return format("bad ZIP64 end of central directory record");
        }
        count = u64_at(&record, 32);
        directory_len = u64_at(&record, 40);
        directory_start = u64_at(&record, 48);
    }
    if directory_start.saturating_add(directory_len) > len {
        return format("the central directory lies beyond the end of the file");
    }
    let mut directory = vec![0; directory_len as usize];
    file.seek(SeekFrom::Start(directory_start))?;
    file.read_exact(&mut directory)?;
    let mut entries = Vec::with_capacity(count.min(1 << 20) as usize);
    let mut at = 0usize;
    while entries.len() as u64 != count {
        if at + 46 > directory.len() || u32_at(&directory, at) != CENTRAL_SIGNATURE {
            return format("truncated or corrupt central directory");
        }
        let method = u16_at(&directory, at + 10);
        let crc = u32_at(&directory, at + 16);
        let compressed = u64::from(u32_at(&directory, at + 20));
        let size = u64::from(u32_at(&directory, at + 24));
        let name_len = usize::from(u16_at(&directory, at + 28));
        let extra_len = usize::from(u16_at(&directory, at + 30));
        let comment_len = usize::from(u16_at(&directory, at + 32));
        let local_header = u64::from(u32_at(&directory, at + 42));
        let name_end = at + 46 + name_len;
        if name_end > directory.len() {
            return format("truncated central directory entry");
        }
        let name = String::from_utf8_lossy(&directory[at + 46..name_end]).into_owned();
        entries.push(Entry {
            name,
            method,
            crc,
            compressed,
            size,
            local_header,
        });
        at = name_end + extra_len + comment_len;
    }
    Ok(entries)
}

fn read_entry(file: &mut File, entry: &Entry) -> std::result::Result<Vec<u8>, Failure> {
    if entry.size > MAX_ENTRY || entry.compressed > MAX_ENTRY {
        return format(format!("{} is too large to read", entry.name));
    }
    let mut header = [0u8; 30];
    file.seek(SeekFrom::Start(entry.local_header))?;
    file.read_exact(&mut header)?;
    if u32_at(&header, 0) != LOCAL_SIGNATURE {
        return format(format!("bad local header for {}", entry.name));
    }
    let skip = u64::from(u16_at(&header, 26)) + u64::from(u16_at(&header, 28));
    file.seek(SeekFrom::Current(skip as i64))?;
    let mut raw = vec![0; entry.compressed as usize];
    file.read_exact(&mut raw)?;
    let data = match entry.method {
        0 => raw,
        8 => miniz_oxide::inflate::decompress_to_vec_with_limit(&raw, entry.size as usize)
            .map_err(|e| Failure::Format(format!("{}: {e:?}", entry.name)))?,
        method => {
            return format(format!(
                "{} uses compression method {method}; only stored and deflated files are \
                 supported",
                entry.name
            ));
        }
    };
    if data.len() as u64 != entry.size || crc32(&data) != entry.crc {
        return format(format!("{} is corrupt (size or CRC mismatch)", entry.name));
    }
    Ok(data)
}

/// The CRC-32 ZIP uses (IEEE 802.3, reflected).
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A ZIP archive holding `files`, deflated where `deflate` is set, as `zip` tools write
    /// them. For tests.
    pub(crate) fn build(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data, deflate) in files {
            let offset = out.len() as u32;
            let (method, body) = if *deflate {
                (8u16, miniz_oxide::deflate::compress_to_vec(data, 6))
            } else {
                (0u16, data.to_vec())
            };
            let crc = crc32(data);
            let mut local = Vec::new();
            local.extend_from_slice(&LOCAL_SIGNATURE.to_le_bytes());
            local.extend_from_slice(&[20, 0, 0, 0]);
            local.extend_from_slice(&method.to_le_bytes());
            local.extend_from_slice(&[0; 4]);
            local.extend_from_slice(&crc.to_le_bytes());
            local.extend_from_slice(&(body.len() as u32).to_le_bytes());
            local.extend_from_slice(&(data.len() as u32).to_le_bytes());
            local.extend_from_slice(&(name.len() as u16).to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes());
            local.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&local);
            out.extend_from_slice(&body);
            central.extend_from_slice(&CENTRAL_SIGNATURE.to_le_bytes());
            central.extend_from_slice(&[20, 0, 20, 0, 0, 0]);
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0; 4]);
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(body.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 12]);
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let directory_start = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&EOCD_SIGNATURE.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&directory_start.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn crc_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn stored_and_deflated_files_read_back() {
        let dir = std::env::temp_dir().join(format!("dseg-pack-archive-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.pack");
        let big = b"flash ".repeat(1000);
        std::fs::write(
            &path,
            build(&[
                ("Vendor.Pack.pdsc", b"<package/>", false),
                ("CMSIS/Flash/Algo.FLM", &big, true),
            ]),
        )
        .unwrap();
        let archive = Archive::open(&path).unwrap();
        assert_eq!(
            archive.names().collect::<Vec<_>>(),
            ["Vendor.Pack.pdsc", "CMSIS/Flash/Algo.FLM"]
        );
        assert_eq!(
            archive.read("Vendor.Pack.pdsc").unwrap().unwrap(),
            b"<package/>"
        );
        assert_eq!(
            archive.read("cmsis\\flash\\algo.flm").unwrap().unwrap(),
            big
        );
        assert!(archive.read("missing").unwrap().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn other_files_are_refused() {
        let dir = std::env::temp_dir().join(format!("dseg-pack-notzip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.pack");
        std::fs::write(&path, b"not a zip file at all").unwrap();
        let err = Archive::open(&path).unwrap_err();
        assert!(err.to_string().contains("not a ZIP archive"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
