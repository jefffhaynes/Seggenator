//! Target memory access.

use crate::{Error, Result};

/// Word-granular access to target memory.
///
/// Addresses are 64-bit so that the same trait serves targets with large physical address
/// spaces; implementations reject addresses they cannot reach with
/// [`Error::AddressOutOfRange`].
pub trait MemoryAccess {
    /// Reads `out.len()` consecutive words starting at the word-aligned `address`.
    fn read_block_u32(&mut self, address: u64, out: &mut [u32]) -> Result<()>;

    /// Writes consecutive words starting at the word-aligned `address`.
    fn write_block_u32(&mut self, address: u64, data: &[u32]) -> Result<()>;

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

    /// Reads bytes from any address, using word reads that cover the range.
    fn read_bytes(&mut self, address: u64, out: &mut [u8]) -> Result<()> {
        if out.is_empty() {
            return Ok(());
        }
        let start = address & !3;
        let end = address
            .checked_add(out.len() as u64)
            .ok_or(Error::AddressOutOfRange(address))?;
        let words = usize::try_from((end - start).div_ceil(4))
            .map_err(|_| Error::InvalidArgument("read too large"))?;
        let mut buf = vec![0u32; words];
        self.read_block_u32(start, &mut buf)?;
        let bytes: Vec<u8> = buf.iter().flat_map(|w| w.to_le_bytes()).collect();
        let skip = (address - start) as usize;
        out.copy_from_slice(&bytes[skip..skip + out.len()]);
        Ok(())
    }

    /// Writes bytes to a word-aligned address. The length must be a multiple of four.
    fn write_bytes(&mut self, address: u64, data: &[u8]) -> Result<()> {
        if address % 4 != 0 {
            return Err(Error::Unaligned { address, align: 4 });
        }
        if data.len() % 4 != 0 {
            return Err(Error::InvalidArgument(
                "byte writes must be a multiple of four bytes",
            ));
        }
        let words: Vec<u32> = data
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        self.write_block_u32(address, &words)
    }
}

impl<M: MemoryAccess + ?Sized> MemoryAccess for &mut M {
    fn read_block_u32(&mut self, address: u64, out: &mut [u32]) -> Result<()> {
        (**self).read_block_u32(address, out)
    }

    fn write_block_u32(&mut self, address: u64, data: &[u32]) -> Result<()> {
        (**self).write_block_u32(address, data)
    }
}
