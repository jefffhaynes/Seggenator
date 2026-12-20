//! Firmware images for flashing: ELF, Intel HEX and raw binary.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::types::Segment;

/// Data to program, as address-sorted, non-overlapping segments.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlashImage {
    /// The segments.
    pub segments: Vec<Segment>,
}

impl FlashImage {
    /// Reads an image from a file, choosing the format from its contents: ELF by its magic
    /// number, Intel HEX by a leading `:`. Anything else is an error; use
    /// [`from_bin`](Self::from_bin) for raw binaries, which need a load address.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.starts_with(b"\x7fELF") {
            Self::from_elf(bytes)
        } else if bytes.first() == Some(&b':') {
            let text = std::str::from_utf8(bytes)
                .map_err(|_| Error::Image("Intel HEX file is not ASCII".into()))?;
            Self::from_ihex(text)
        } else {
            Err(Error::Image(
                "not an ELF or Intel HEX file; give a load address to flash a raw binary".into(),
            ))
        }
    }

    /// A raw binary loaded at `address`.
    pub fn from_bin(address: u64, data: Vec<u8>) -> Self {
        Self::from_segments(vec![Segment { address, data }])
    }

    /// Builds an image from segments in any order, merging adjacent ones.
    ///
    /// Overlapping segments keep the bytes of the later one.
    pub fn from_segments(mut segments: Vec<Segment>) -> Self {
        segments.retain(|s| !s.data.is_empty());
        segments.sort_by_key(|s| s.address);
        let mut merged: Vec<Segment> = Vec::with_capacity(segments.len());
        for segment in segments {
            if let Some(last) = merged.last_mut() {
                let last_end = last.address + last.data.len() as u64;
                if segment.address <= last_end {
                    let offset = (segment.address - last.address) as usize;
                    let end = offset + segment.data.len();
                    if end > last.data.len() {
                        last.data.resize(end, 0);
                    }
                    last.data[offset..end].copy_from_slice(&segment.data);
                    continue;
                }
            }
            merged.push(segment);
        }
        Self { segments: merged }
    }

    /// Total bytes in all segments.
    pub fn len(&self) -> u64 {
        self.segments.iter().map(|s| s.data.len() as u64).sum()
    }

    /// Whether the image holds no data.
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// The loadable segments of a 32-bit little-endian ELF file, at their physical (load)
    /// addresses: `PT_LOAD` program headers with file contents.
    pub fn from_elf(bytes: &[u8]) -> Result<Self> {
        let bad = |what: &str| Error::Image(format!("ELF: {what}"));
        if bytes.len() < 52 || !bytes.starts_with(b"\x7fELF") {
            return Err(bad("too short or missing the ELF magic number"));
        }
        if bytes[4] != 1 {
            return Err(bad("only 32-bit ELF files are supported"));
        }
        if bytes[5] != 1 {
            return Err(bad("only little-endian ELF files are supported"));
        }
        let u16_at = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        let u32_at = |at: usize| -> Result<u32> {
            bytes
                .get(at..at + 4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .ok_or_else(|| bad("truncated program header"))
        };
        let phoff = u32_at(28)? as usize;
        let phentsize = usize::from(u16_at(42));
        let phnum = usize::from(u16_at(44));
        if phentsize < 32 {
            return Err(bad("program header entries are too small"));
        }
        const PT_LOAD: u32 = 1;
        let mut segments = Vec::new();
        for i in 0..phnum {
            let at = phoff + i * phentsize;
            if u32_at(at)? != PT_LOAD {
                continue;
            }
            let offset = u32_at(at + 4)? as usize;
            let paddr = u32_at(at + 12)?;
            let filesz = u32_at(at + 16)? as usize;
            if filesz == 0 {
                continue;
            }
            let data = bytes
                .get(offset..offset + filesz)
                .ok_or_else(|| bad("segment extends past the end of the file"))?;
            segments.push(Segment {
                address: u64::from(paddr),
                data: data.to_vec(),
            });
        }
        if segments.is_empty() {
            return Err(bad("no loadable segments"));
        }
        Ok(Self::from_segments(segments))
    }

    /// The data records of an Intel HEX file.
    pub fn from_ihex(text: &str) -> Result<Self> {
        let mut segments = Vec::new();
        let mut base: u64 = 0;
        for (number, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let bad = |what: &str| Error::Image(format!("Intel HEX line {}: {what}", number + 1));
            let hex = line
                .strip_prefix(':')
                .ok_or_else(|| bad("missing the leading ':'"))?;
            if hex.len() % 2 != 0 || hex.len() < 10 {
                return Err(bad("malformed record"));
            }
            let bytes: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
                .collect::<std::result::Result<_, _>>()
                .map_err(|_| bad("not hexadecimal"))?;
            if bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b)) != 0 {
                return Err(bad("checksum mismatch"));
            }
            let len = usize::from(bytes[0]);
            if bytes.len() != len + 5 {
                return Err(bad("length field does not match the record"));
            }
            let offset = u64::from(u16::from_be_bytes([bytes[1], bytes[2]]));
            let data = &bytes[4..4 + len];
            match bytes[3] {
                0x00 => segments.push(Segment {
                    address: base + offset,
                    data: data.to_vec(),
                }),
                0x01 => break,
                0x02 if len == 2 => base = u64::from(u16::from_be_bytes([data[0], data[1]])) << 4,
                0x04 if len == 2 => base = u64::from(u16::from_be_bytes([data[0], data[1]])) << 16,
                0x03 | 0x05 => {}
                _ => return Err(bad("unknown record type")),
            }
        }
        Ok(Self::from_segments(segments))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_segments_merge() {
        let image = FlashImage::from_segments(vec![
            Segment {
                address: 0x104,
                data: vec![5, 6],
            },
            Segment {
                address: 0x100,
                data: vec![1, 2, 3, 4],
            },
            Segment {
                address: 0x200,
                data: vec![9],
            },
        ]);
        assert_eq!(image.segments.len(), 2);
        assert_eq!(image.segments[0].data, [1, 2, 3, 4, 5, 6]);
        assert_eq!(image.len(), 7);
    }

    #[test]
    fn intel_hex_records_are_decoded() {
        let text = ":020000040800F2\n:0400000001020304F2\n:00000001FF\n";
        let image = FlashImage::from_ihex(text).unwrap();
        assert_eq!(
            image.segments,
            [Segment {
                address: 0x0800_0000,
                data: vec![1, 2, 3, 4]
            }]
        );
        assert!(FlashImage::from_ihex(":0400000001020304F3\n").is_err());
    }

    #[test]
    fn elf_load_segments_use_physical_addresses() {
        // A minimal ELF32 header with one PT_LOAD program header.
        let mut elf = vec![0u8; 52 + 32 + 4];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 1;
        elf[5] = 1;
        elf[28..32].copy_from_slice(&52u32.to_le_bytes());
        elf[42..44].copy_from_slice(&32u16.to_le_bytes());
        elf[44..46].copy_from_slice(&1u16.to_le_bytes());
        let ph = 52;
        elf[ph..ph + 4].copy_from_slice(&1u32.to_le_bytes());
        elf[ph + 4..ph + 8].copy_from_slice(&84u32.to_le_bytes());
        elf[ph + 8..ph + 12].copy_from_slice(&0x2000_0000u32.to_le_bytes());
        elf[ph + 12..ph + 16].copy_from_slice(&0x0800_0000u32.to_le_bytes());
        elf[ph + 16..ph + 20].copy_from_slice(&4u32.to_le_bytes());
        elf[84..88].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let image = FlashImage::from_bytes(&elf).unwrap();
        assert_eq!(
            image.segments,
            [Segment {
                address: 0x0800_0000,
                data: vec![0xDE, 0xAD, 0xBE, 0xEF]
            }]
        );
    }
}
