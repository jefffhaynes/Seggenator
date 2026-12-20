//! Finding the control block.
//!
//! The quickest way is the `_SEGGER_RTT` symbol in the firmware's ELF file (see
//! [`crate::elf`]). Without one, RAM is scanned for the "SEGGER RTT" ID. SEGGER's
//! initialisation writes the ID last and never keeps it as one string literal, so a match in
//! RAM is a control block that has been initialised; each match is still checked in full
//! before it is used.

use std::fmt;
use std::str::FromStr;

use dbg_core::MemoryAccess;
use serde::{Deserialize, Serialize};

use crate::RttError;
use crate::layout::{self, ControlBlock};

/// A range of target memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemRegion {
    /// Start address.
    pub start: u64,
    /// Length in bytes.
    pub len: u64,
}

impl MemRegion {
    /// A region from its start and length.
    pub fn new(start: u64, len: u64) -> Self {
        Self { start, len }
    }

    /// One past the last address.
    pub fn end(&self) -> u64 {
        self.start + self.len
    }
}

impl fmt::Display for MemRegion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#010x}..{:#010x}", self.start, self.end())
    }
}

/// Parses a number in decimal or `0x` hex, with an optional `K` or `M` suffix.
pub fn parse_number(s: &str) -> Result<u64, String> {
    let s = s.trim().replace('_', "");
    let (digits, scale) = match s.chars().last() {
        Some('k' | 'K') => (&s[..s.len() - 1], 1024),
        Some('m' | 'M') => (&s[..s.len() - 1], 1024 * 1024),
        _ => (s.as_str(), 1),
    };
    let value = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16)
    } else {
        digits.parse()
    }
    .map_err(|_| format!("'{s}' is not a number"))?;
    value
        .checked_mul(scale)
        .ok_or_else(|| format!("'{s}' is too large"))
}

impl FromStr for MemRegion {
    type Err = String;

    /// Accepts `START..END`, `START+LEN` and `START:LEN`, e.g. `0x20000000..0x20010000` or
    /// `0x20000000+64K`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || format!("'{s}' is not a memory range: use START..END or START+LEN");
        if let Some((a, b)) = s.split_once("..") {
            let start = parse_number(a)?;
            let end = parse_number(b)?;
            if end <= start {
                return Err(bad());
            }
            return Ok(Self::new(start, end - start));
        }
        if let Some((a, b)) = s.split_once('+').or_else(|| s.split_once(':')) {
            let len = parse_number(b)?;
            if len == 0 {
                return Err(bad());
            }
            return Ok(Self::new(parse_number(a)?, len));
        }
        Err(bad())
    }
}

/// Bytes read per scan step.
pub const SCAN_CHUNK: usize = 4096;

/// Addresses of every 4-byte-aligned "SEGGER RTT" ID in `bytes`, which were read at `base`.
pub fn scan_bytes(base: u64, bytes: &[u8]) -> Vec<u64> {
    let needle_len = layout::ID.len() + 1;
    let mut found = Vec::new();
    if bytes.len() < needle_len {
        return found;
    }
    for i in 0..=bytes.len() - needle_len {
        if (base + i as u64) % 4 == 0 && layout::has_id(&bytes[i..]) {
            found.push(base + i as u64);
        }
    }
    found
}

/// Describes a list of regions for messages.
pub fn describe(regions: &[MemRegion]) -> String {
    if regions.is_empty() {
        return "no memory (no regions given)".into();
    }
    regions
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// A control block found by [`scan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Address of the control block.
    pub address: u64,
    /// Other places that held the ID, with why each was passed over.
    pub rejected: Vec<(u64, String)>,
}

/// Scans `regions` for a valid control block. When several are valid, the first is used.
///
/// Chunks the probe cannot read are skipped, so a region list can be generous; if no chunk
/// at all could be read, the memory error is returned.
pub fn scan<M: MemoryAccess + ?Sized>(
    mem: &mut M,
    regions: &[MemRegion],
) -> Result<Found, RttError> {
    let overlap = layout::ID.len() as u64;
    let mut candidates = Vec::new();
    let mut last_error = None;
    let mut any_read = false;
    for region in regions {
        let mut at = region.start & !3;
        while at < region.end() {
            let len = (SCAN_CHUNK as u64).min(region.end() - at);
            let len = (len + 3) & !3;
            let mut chunk = vec![0u8; len as usize];
            match mem.read_bytes(at, &mut chunk) {
                Ok(()) => {
                    any_read = true;
                    for address in scan_bytes(at, &chunk) {
                        if !candidates.contains(&address) {
                            candidates.push(address);
                        }
                    }
                }
                Err(e) => last_error = Some(e),
            }
            if at + len >= region.end() {
                break;
            }
            at += len - (overlap & !3);
        }
    }
    if !any_read {
        if let Some(e) = last_error {
            return Err(e.into());
        }
    }
    let mut rejected = Vec::new();
    for address in candidates {
        match check(mem, address) {
            Ok(()) => {
                return Ok(Found { address, rejected });
            }
            Err(e) => rejected.push((address, e.to_string())),
        }
    }
    if let Some((address, why)) = rejected.first() {
        return Err(RttError::Invalid {
            address: *address,
            what: why.clone(),
        });
    }
    Err(RttError::NotFound {
        searched: describe(regions),
    })
}

/// Reads and checks the control block at `address`.
pub fn check<M: MemoryAccess + ?Sized>(mem: &mut M, address: u64) -> Result<(), RttError> {
    let mut header = [0u8; layout::HEADER_LEN];
    mem.read_bytes(address, &mut header)?;
    let (up, down) = ControlBlock::counts(address, &header)?;
    let mut bytes = vec![0u8; ControlBlock::len_for(up, down)];
    mem.read_bytes(address, &mut bytes)?;
    ControlBlock::parse(address, &bytes).map(|_| ())
}

/// How to find the control block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Locate {
    /// At a known address, e.g. from the ELF symbol or the user.
    Address(u64),
    /// By scanning these regions.
    Scan(Vec<MemRegion>),
}

impl Locate {
    /// Finds the control block's address.
    pub fn find<M: MemoryAccess + ?Sized>(&self, mem: &mut M) -> Result<u64, RttError> {
        match self {
            Locate::Address(address) => {
                check(mem, *address)?;
                Ok(*address)
            }
            Locate::Scan(regions) => scan(mem, regions).map(|f| f.address),
        }
    }
}

impl fmt::Display for Locate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Locate::Address(a) => write!(f, "address {a:#010x}"),
            Locate::Scan(regions) => write!(f, "scan of {}", describe(regions)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flat::FlatMemory;
    use crate::layout::Descriptor;

    fn block() -> Vec<u8> {
        layout::encode(
            &[Descriptor {
                buffer: 0x2000_8000,
                size: 256,
                ..Default::default()
            }],
            &[],
        )
    }

    #[test]
    fn parses_ranges() {
        assert_eq!(
            "0x20000000..0x20010000".parse::<MemRegion>().unwrap(),
            MemRegion::new(0x2000_0000, 0x1_0000)
        );
        assert_eq!(
            "0x20000000+64K".parse::<MemRegion>().unwrap(),
            MemRegion::new(0x2000_0000, 0x1_0000)
        );
        assert_eq!(
            "536870912:1M".parse::<MemRegion>().unwrap(),
            MemRegion::new(0x2000_0000, 0x10_0000)
        );
        assert!("0x10..0x8".parse::<MemRegion>().is_err());
        assert!("nonsense".parse::<MemRegion>().is_err());
    }

    #[test]
    fn finds_a_block_across_a_chunk_boundary() {
        let mut mem = FlatMemory::new(0x2000_0000, 0x1_0000);
        // Straddle the first 4 KiB chunk boundary.
        let address = 0x2000_0000 + SCAN_CHUNK as u64 - 4;
        mem.load(address, &block());
        let found = scan(&mut mem, &[MemRegion::new(0x2000_0000, 0x1_0000)]).unwrap();
        assert_eq!(found.address, address);
    }

    #[test]
    fn skips_ids_that_are_not_control_blocks() {
        let mut mem = FlatMemory::new(0x2000_0000, 0x4000);
        // A stray copy of the ID with garbage after it.
        mem.load(0x2000_0040, b"SEGGER RTT\0\0\0\0\0\0\xff\xff\xff\xff");
        mem.load(0x2000_0800, &block());
        let found = scan(&mut mem, &[MemRegion::new(0x2000_0000, 0x4000)]).unwrap();
        assert_eq!(found.address, 0x2000_0800);
        assert_eq!(found.rejected.len(), 1);
        assert!(found.rejected[0].1.contains("implausible"));
    }

    #[test]
    fn says_where_it_looked_when_nothing_is_there() {
        let mut mem = FlatMemory::new(0x2000_0000, 0x1000);
        let err = scan(&mut mem, &[MemRegion::new(0x2000_0000, 0x1000)]).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("0x20000000..0x20001000"), "{text}");
        assert!(text.contains("SEGGER_RTT_Init"), "{text}");
    }

    #[test]
    fn unreadable_chunks_are_skipped() {
        let mut mem = FlatMemory::new(0x2000_0000, 0x2000);
        mem.load(0x2000_1000, &block());
        // The region runs past the end of the memory.
        let found = scan(&mut mem, &[MemRegion::new(0x2000_0000, 0x10_0000)]).unwrap();
        assert_eq!(found.address, 0x2000_1000);
        let err = scan(&mut mem, &[MemRegion::new(0x1000_0000, 0x1000)]).unwrap_err();
        assert!(matches!(err, RttError::Memory(_)), "{err}");
    }
}
