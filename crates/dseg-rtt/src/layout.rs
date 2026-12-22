//! Layout of the SEGGER RTT control block in target memory.
//!
//! The control block is a plain C struct that firmware places in RAM (the symbol is
//! `_SEGGER_RTT`, usually in `.bss`):
//!
//! ```text
//! offset  size  field
//!      0    16  acID: "SEGGER RTT" padded with NUL bytes
//!     16     4  MaxNumUpBuffers
//!     20     4  MaxNumDownBuffers
//!     24  24*n  MaxNumUpBuffers up-buffer descriptors, then MaxNumDownBuffers down-buffer
//!               descriptors
//! ```
//!
//! Every descriptor is six 32-bit words: name pointer, buffer pointer, buffer size, write
//! offset, read offset and flags. Up buffers carry data from target to host: the target
//! owns the write offset and the host owns the read offset. Down buffers carry data from
//! host to target, with the ownership reversed. A ring holds at most `size - 1` bytes, so
//! equal offsets always mean empty.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::RttError;

/// The ID at the start of an initialised control block.
pub const ID: &[u8; 10] = b"SEGGER RTT";

/// Length of the ID field.
pub const ID_FIELD_LEN: usize = 16;

/// Length of the control block header: the ID field and the two channel counts.
pub const HEADER_LEN: usize = 24;

/// Length of one buffer descriptor.
pub const DESCRIPTOR_LEN: usize = 24;

/// Upper bound on the channel count in each direction. Larger counts are treated as a sign
/// that the bytes are not a control block.
pub const MAX_CHANNELS: u32 = 255;

/// Byte offsets of the fields within a buffer descriptor.
pub mod field {
    /// Pointer to the channel's NUL-terminated name.
    pub const NAME: u64 = 0;
    /// Pointer to the ring buffer.
    pub const BUFFER: u64 = 4;
    /// Size of the ring buffer in bytes.
    pub const SIZE: u64 = 8;
    /// Write offset.
    pub const WRITE: u64 = 12;
    /// Read offset.
    pub const READ: u64 = 16;
    /// Flags; the low two bits are the operating mode.
    pub const FLAGS: u64 = 20;
}

/// Which way a channel carries data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// Target to host.
    Up,
    /// Host to target.
    Down,
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Direction::Up => "up",
            Direction::Down => "down",
        })
    }
}

/// What the target does when an up buffer has no room for a write.
///
/// Serialized as the short names `skip`, `trim` and `block`, the same as
/// [`as_str`](Mode::as_str) and [`FromStr`](std::str::FromStr).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Mode {
    /// Drop the whole write. SEGGER's default: the target never waits for the host.
    #[serde(rename = "skip")]
    NoBlockSkip,
    /// Write what fits and drop the rest.
    #[serde(rename = "trim")]
    NoBlockTrim,
    /// Wait until the host has read enough. Nothing is lost, but the target stalls while
    /// no host is reading.
    #[serde(rename = "block")]
    BlockIfFull,
}

impl Mode {
    /// Mask of the mode bits within the flags word.
    pub const FLAGS_MASK: u32 = 0b11;

    /// Decodes the mode bits of a descriptor's flags word. The reserved value 3 reads as
    /// [`Mode::NoBlockSkip`], which is how SEGGER's implementation treats it.
    pub fn from_flags(flags: u32) -> Self {
        match flags & Self::FLAGS_MASK {
            1 => Mode::NoBlockTrim,
            2 => Mode::BlockIfFull,
            _ => Mode::NoBlockSkip,
        }
    }

    /// The mode bits for the flags word.
    pub fn bits(self) -> u32 {
        match self {
            Mode::NoBlockSkip => 0,
            Mode::NoBlockTrim => 1,
            Mode::BlockIfFull => 2,
        }
    }

    /// Short name: `skip`, `trim` or `block`.
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::NoBlockSkip => "skip",
            Mode::NoBlockTrim => "trim",
            Mode::BlockIfFull => "block",
        }
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for Mode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "skip" | "no-block-skip" | "noblockskip" => Ok(Mode::NoBlockSkip),
            "trim" | "no-block-trim" | "noblocktrim" => Ok(Mode::NoBlockTrim),
            "block" | "block-if-full" | "blockiffull" => Ok(Mode::BlockIfFull),
            _ => Err(format!("unknown RTT mode '{s}': use skip, trim or block")),
        }
    }
}

/// One buffer descriptor as read from target memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Descriptor {
    /// Pointer to the channel name, or 0.
    pub name: u32,
    /// Pointer to the ring buffer.
    pub buffer: u32,
    /// Ring buffer size in bytes; 0 for a channel the firmware has not configured.
    pub size: u32,
    /// Write offset.
    pub write: u32,
    /// Read offset.
    pub read: u32,
    /// Flags word.
    pub flags: u32,
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

impl Descriptor {
    /// Parses a descriptor from its 24 little-endian bytes.
    ///
    /// # Panics
    ///
    /// If `bytes` is shorter than [`DESCRIPTOR_LEN`].
    pub fn parse(bytes: &[u8]) -> Self {
        Self {
            name: word(bytes, 0),
            buffer: word(bytes, 4),
            size: word(bytes, 8),
            write: word(bytes, 12),
            read: word(bytes, 16),
            flags: word(bytes, 20),
        }
    }

    /// Whether the firmware has given this channel a buffer.
    pub fn is_configured(&self) -> bool {
        self.size != 0
    }

    /// Bytes waiting between the read and write offsets.
    pub fn used(&self) -> u32 {
        if self.size == 0 {
            return 0;
        }
        (self.write.wrapping_add(self.size).wrapping_sub(self.read)) % self.size
    }

    /// Bytes that can still be written without overtaking the reader.
    pub fn free(&self) -> u32 {
        self.size.saturating_sub(1).saturating_sub(self.used())
    }

    /// Checks the descriptor for values a working firmware never produces.
    pub fn check(&self) -> Result<(), String> {
        if self.size == 0 {
            return Ok(());
        }
        if self.buffer == 0 {
            return Err(format!("buffer of {} bytes at address 0", self.size));
        }
        if u64::from(self.buffer) + u64::from(self.size) > 1 << 32 {
            return Err(format!(
                "buffer at {:#010x} of {} bytes runs past the end of the address space",
                self.buffer, self.size
            ));
        }
        if self.write >= self.size {
            return Err(format!(
                "write offset {} is outside the {}-byte buffer",
                self.write, self.size
            ));
        }
        if self.read >= self.size {
            return Err(format!(
                "read offset {} is outside the {}-byte buffer",
                self.read, self.size
            ));
        }
        Ok(())
    }
}

/// A parsed control block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlBlock {
    /// Address of the control block in target memory.
    pub address: u64,
    /// Up-buffer descriptors, one per slot including unconfigured ones.
    pub up: Vec<Descriptor>,
    /// Down-buffer descriptors, one per slot including unconfigured ones.
    pub down: Vec<Descriptor>,
}

/// Whether `bytes` start with the control block ID.
pub fn has_id(bytes: &[u8]) -> bool {
    bytes.len() > ID.len() && &bytes[..ID.len()] == ID && bytes[ID.len()] == 0
}

impl ControlBlock {
    /// Total length of a control block with the given channel counts.
    pub fn len_for(up: u32, down: u32) -> usize {
        HEADER_LEN + DESCRIPTOR_LEN * (up as usize + down as usize)
    }

    /// Reads the channel counts from a header, checking the ID and the bounds.
    pub fn counts(address: u64, header: &[u8]) -> Result<(u32, u32), RttError> {
        if header.len() < HEADER_LEN {
            return Err(RttError::Invalid {
                address,
                what: format!("only {} bytes of header", header.len()),
            });
        }
        if !has_id(header) {
            return Err(RttError::NotInitialized { address });
        }
        let up = word(header, ID_FIELD_LEN);
        let down = word(header, ID_FIELD_LEN + 4);
        if up > MAX_CHANNELS || down > MAX_CHANNELS {
            return Err(RttError::Invalid {
                address,
                what: format!("implausible channel counts: {up} up, {down} down"),
            });
        }
        if up == 0 && down == 0 {
            return Err(RttError::Invalid {
                address,
                what: "no channels in either direction".into(),
            });
        }
        Ok((up, down))
    }

    /// Parses and checks a whole control block.
    pub fn parse(address: u64, bytes: &[u8]) -> Result<Self, RttError> {
        let (up, down) = Self::counts(address, bytes)?;
        let len = Self::len_for(up, down);
        if bytes.len() < len {
            return Err(RttError::Invalid {
                address,
                what: format!("{} bytes given, the block needs {len}", bytes.len()),
            });
        }
        let descriptor = |i: usize| Descriptor::parse(&bytes[HEADER_LEN + i * DESCRIPTOR_LEN..]);
        let up_list: Vec<_> = (0..up as usize).map(descriptor).collect();
        let down_list: Vec<_> = (up as usize..(up + down) as usize)
            .map(descriptor)
            .collect();
        for (direction, list) in [(Direction::Up, &up_list), (Direction::Down, &down_list)] {
            for (i, d) in list.iter().enumerate() {
                d.check().map_err(|what| RttError::Invalid {
                    address,
                    what: format!("{direction} channel {i}: {what}"),
                })?;
            }
        }
        Ok(Self {
            address,
            up: up_list,
            down: down_list,
        })
    }

    /// Length of this control block in bytes.
    pub fn len(&self) -> usize {
        Self::len_for(self.up.len() as u32, self.down.len() as u32)
    }

    /// Whether the block has no channels. Never true for a block that parsed.
    pub fn is_empty(&self) -> bool {
        self.up.is_empty() && self.down.is_empty()
    }
}

/// Address of a descriptor within the control block at `address`.
pub fn descriptor_address(
    address: u64,
    up_count: usize,
    direction: Direction,
    index: usize,
) -> u64 {
    let slot = match direction {
        Direction::Up => index,
        Direction::Down => up_count + index,
    };
    address + (HEADER_LEN + slot * DESCRIPTOR_LEN) as u64
}

/// Builds the bytes of a control block; for tests and the simulator.
pub fn encode(up: &[Descriptor], down: &[Descriptor]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ControlBlock::len_for(up.len() as u32, down.len() as u32));
    out.extend_from_slice(ID);
    out.resize(ID_FIELD_LEN, 0);
    out.extend_from_slice(&(up.len() as u32).to_le_bytes());
    out.extend_from_slice(&(down.len() as u32).to_le_bytes());
    for d in up.iter().chain(down) {
        for w in [d.name, d.buffer, d.size, d.write, d.read, d.flags] {
            out.extend_from_slice(&w.to_le_bytes());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(buffer: u32, size: u32, write: u32, read: u32) -> Descriptor {
        Descriptor {
            name: 0,
            buffer,
            size,
            write,
            read,
            flags: 0,
        }
    }

    #[test]
    fn round_trips_through_encode() {
        let up = [desc(0x2000_1000, 1024, 10, 4), Descriptor::default()];
        let down = [desc(0x2000_2000, 16, 0, 0)];
        let bytes = encode(&up, &down);
        assert_eq!(bytes.len(), 24 + 3 * 24);
        let cb = ControlBlock::parse(0x2000_0000, &bytes).unwrap();
        assert_eq!(cb.up, up);
        assert_eq!(cb.down, down);
        assert_eq!(
            descriptor_address(0x2000_0000, 2, Direction::Down, 0),
            0x2000_0000 + 24 + 2 * 24
        );
    }

    #[test]
    fn used_and_free_follow_the_ring() {
        let d = desc(0x1000, 8, 2, 6);
        assert_eq!(d.used(), 4);
        assert_eq!(d.free(), 3);
        let full = desc(0x1000, 8, 5, 6);
        assert_eq!(full.used(), 7);
        assert_eq!(full.free(), 0);
        assert_eq!(desc(0x1000, 8, 3, 3).used(), 0);
    }

    #[test]
    fn rejects_bad_blocks_with_reasons() {
        let mut bytes = encode(&[desc(0x2000_1000, 64, 64, 0)], &[]);
        let err = ControlBlock::parse(0, &bytes).unwrap_err().to_string();
        assert!(err.contains("write offset 64"), "{err}");

        bytes[0] = b'X';
        assert!(matches!(
            ControlBlock::parse(0, &bytes),
            Err(RttError::NotInitialized { .. })
        ));

        let mut huge = encode(&[], &[desc(0x2000_0000, 16, 0, 0)]);
        huge[16..20].copy_from_slice(&1000u32.to_le_bytes());
        let err = ControlBlock::parse(0, &huge).unwrap_err().to_string();
        assert!(err.contains("implausible"), "{err}");
    }

    #[test]
    fn id_needs_its_terminator() {
        assert!(has_id(b"SEGGER RTT\0\0\0\0\0\0"));
        assert!(!has_id(b"SEGGER RTTX"));
        assert!(!has_id(b"SEGGER"));
    }

    #[test]
    fn modes_parse_and_print() {
        for mode in [Mode::NoBlockSkip, Mode::NoBlockTrim, Mode::BlockIfFull] {
            assert_eq!(Mode::from_flags(mode.bits() | 0x100), mode);
            assert_eq!(mode.as_str().parse::<Mode>().unwrap(), mode);
        }
        assert_eq!(Mode::from_flags(3), Mode::NoBlockSkip);
    }
}
