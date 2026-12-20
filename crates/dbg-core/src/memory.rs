//! Target memory access.

use crate::{Error, Result};

/// Access to target memory in 8-, 16- and 32-bit units.
///
/// Addresses are 64-bit so that the same trait serves targets with large physical address
/// spaces; implementations reject addresses they cannot reach with
/// [`Error::AddressOutOfRange`].
///
/// Implementations must provide word access. Halfword and byte access default to
/// [`Error::Unsupported`]; [`read_bytes`](Self::read_bytes) and
/// [`write_bytes`](Self::write_bytes) use them only for the unaligned ends of a range.
pub trait MemoryAccess {
    /// Reads `out.len()` consecutive words starting at the word-aligned `address`.
    fn read_block_u32(&mut self, address: u64, out: &mut [u32]) -> Result<()>;

    /// Writes consecutive words starting at the word-aligned `address`.
    fn write_block_u32(&mut self, address: u64, data: &[u32]) -> Result<()>;

    /// Reads consecutive halfwords starting at the halfword-aligned `address`.
    fn read_block_u16(&mut self, _address: u64, _out: &mut [u16]) -> Result<()> {
        Err(Error::Unsupported("halfword memory access"))
    }

    /// Writes consecutive halfwords starting at the halfword-aligned `address`.
    fn write_block_u16(&mut self, _address: u64, _data: &[u16]) -> Result<()> {
        Err(Error::Unsupported("halfword memory access"))
    }

    /// Reads consecutive bytes with byte-sized bus accesses.
    fn read_block_u8(&mut self, _address: u64, _out: &mut [u8]) -> Result<()> {
        Err(Error::Unsupported("byte memory access"))
    }

    /// Writes consecutive bytes with byte-sized bus accesses.
    fn write_block_u8(&mut self, _address: u64, _data: &[u8]) -> Result<()> {
        Err(Error::Unsupported("byte memory access"))
    }

    /// Gets the bus ready for more accesses after one failed with an acknowledge error,
    /// such as by clearing the debug port's sticky error flags. Does nothing by default.
    fn recover(&mut self) -> Result<()> {
        Ok(())
    }

    /// Reads one word.
    fn read_u32(&mut self, address: u64) -> Result<u32> {
        let mut word = [0];
        self.read_block_u32(address, &mut word)?;
        Ok(word[0])
    }

    /// Writes one word.
    fn write_u32(&mut self, address: u64, value: u32) -> Result<()> {
        self.write_block_u32(address, &[value])
    }

    /// Reads bytes from any address.
    ///
    /// The word-aligned middle of the range is read with word accesses; the ends use byte
    /// accesses, or, where those are unsupported, the words that cover them.
    fn read_bytes(&mut self, address: u64, out: &mut [u8]) -> Result<()> {
        if out.is_empty() {
            return Ok(());
        }
        address
            .checked_add(out.len() as u64)
            .ok_or(Error::AddressOutOfRange(address))?;
        let (head, body, _) = split_aligned(address, out.len());
        let (head_out, rest) = out.split_at_mut(head);
        let (body_out, tail_out) = rest.split_at_mut(body);
        read_edge(self, address, head_out)?;
        if !body_out.is_empty() {
            let mut words = vec![0u32; body_out.len() / 4];
            self.read_block_u32(address + head as u64, &mut words)?;
            for (chunk, word) in body_out.as_chunks_mut::<4>().0.iter_mut().zip(&words) {
                chunk.copy_from_slice(&word.to_le_bytes());
            }
        }
        read_edge(self, address + (head + body) as u64, tail_out)
    }

    /// Writes bytes to any address.
    ///
    /// The word-aligned middle of the range is written with word accesses and the ends with
    /// byte accesses, so bytes outside the range are never written.
    fn write_bytes(&mut self, address: u64, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        address
            .checked_add(data.len() as u64)
            .ok_or(Error::AddressOutOfRange(address))?;
        let (head, body, _) = split_aligned(address, data.len());
        if head > 0 {
            self.write_block_u8(address, &data[..head])?;
        }
        if body > 0 {
            let words: Vec<u32> = data[head..head + body]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect();
            self.write_block_u32(address + head as u64, &words)?;
        }
        if head + body < data.len() {
            self.write_block_u8(address + (head + body) as u64, &data[head + body..])?;
        }
        Ok(())
    }
}

/// Splits `len` bytes at `address` into an unaligned head, a word-aligned body whose length
/// is a multiple of four, and a tail.
fn split_aligned(address: u64, len: usize) -> (usize, usize, usize) {
    let head = (((4 - (address % 4)) % 4) as usize).min(len);
    let body = (len - head) / 4 * 4;
    (head, body, len - head - body)
}

/// Reads an unaligned edge of a byte range: byte accesses if supported, otherwise the
/// covering words.
fn read_edge<M: MemoryAccess + ?Sized>(mem: &mut M, address: u64, out: &mut [u8]) -> Result<()> {
    if out.is_empty() {
        return Ok(());
    }
    match mem.read_block_u8(address, out) {
        Err(Error::Unsupported(_)) => {}
        other => return other,
    }
    let start = address & !3;
    let words = (address + out.len() as u64 - start).div_ceil(4) as usize;
    let mut buf = vec![0u32; words];
    mem.read_block_u32(start, &mut buf)?;
    let bytes: Vec<u8> = buf.iter().flat_map(|w| w.to_le_bytes()).collect();
    let skip = (address - start) as usize;
    out.copy_from_slice(&bytes[skip..skip + out.len()]);
    Ok(())
}

impl<M: MemoryAccess + ?Sized> MemoryAccess for &mut M {
    fn read_block_u32(&mut self, address: u64, out: &mut [u32]) -> Result<()> {
        (**self).read_block_u32(address, out)
    }

    fn write_block_u32(&mut self, address: u64, data: &[u32]) -> Result<()> {
        (**self).write_block_u32(address, data)
    }

    fn read_block_u16(&mut self, address: u64, out: &mut [u16]) -> Result<()> {
        (**self).read_block_u16(address, out)
    }

    fn write_block_u16(&mut self, address: u64, data: &[u16]) -> Result<()> {
        (**self).write_block_u16(address, data)
    }

    fn read_block_u8(&mut self, address: u64, out: &mut [u8]) -> Result<()> {
        (**self).read_block_u8(address, out)
    }

    fn write_block_u8(&mut self, address: u64, data: &[u8]) -> Result<()> {
        (**self).write_block_u8(address, data)
    }

    fn recover(&mut self) -> Result<()> {
        (**self).recover()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_split_at_word_boundaries() {
        assert_eq!(split_aligned(0x1000, 8), (0, 8, 0));
        assert_eq!(split_aligned(0x1001, 8), (3, 4, 1));
        assert_eq!(split_aligned(0x1003, 1), (1, 0, 0));
        assert_eq!(split_aligned(0x1002, 1), (1, 0, 0));
        assert_eq!(split_aligned(0x1000, 3), (0, 0, 3));
    }

    /// Word-only memory, to check the fallback for unaligned reads.
    struct Words(Vec<u32>);

    impl MemoryAccess for Words {
        fn read_block_u32(&mut self, address: u64, out: &mut [u32]) -> Result<()> {
            let start = (address / 4) as usize;
            out.copy_from_slice(&self.0[start..start + out.len()]);
            Ok(())
        }
        fn write_block_u32(&mut self, address: u64, data: &[u32]) -> Result<()> {
            let start = (address / 4) as usize;
            self.0[start..start + data.len()].copy_from_slice(data);
            Ok(())
        }
    }

    #[test]
    fn word_only_memory_still_reads_unaligned_bytes() {
        let mut mem = Words(vec![0x4433_2211, 0x8877_6655, 0xCCBB_AA99]);
        let mut out = [0u8; 7];
        mem.read_bytes(3, &mut out).unwrap();
        assert_eq!(out, [0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA]);
        assert!(matches!(
            mem.write_bytes(1, &[0]),
            Err(Error::Unsupported(_))
        ));
        mem.write_bytes(4, &[1, 2, 3, 4]).unwrap();
        assert_eq!(mem.0[1], 0x0403_0201);
    }
}
