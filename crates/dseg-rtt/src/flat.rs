//! A flat block of memory behind [`MemoryAccess`], for tests and the simulator.

use dseg_core::{Error, MemoryAccess, Result};

/// Little-endian RAM at a fixed base address. Accesses outside it fail with
/// [`Error::AddressOutOfRange`], as a bus fault would.
#[derive(Clone, Debug)]
pub struct FlatMemory {
    base: u64,
    bytes: Vec<u8>,
    /// Number of block reads served, to check how many probe round trips an operation takes.
    pub reads: usize,
    /// Number of block writes served.
    pub writes: usize,
}

impl FlatMemory {
    /// `len` zeroed bytes at `base`.
    pub fn new(base: u64, len: usize) -> Self {
        Self {
            base,
            bytes: vec![0; len],
            reads: 0,
            writes: 0,
        }
    }

    /// Base address.
    pub fn base(&self) -> u64 {
        self.base
    }

    /// Length in bytes.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether the memory has no bytes.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    fn offset(&self, address: u64, len: usize) -> Result<usize> {
        let offset = address
            .checked_sub(self.base)
            .ok_or(Error::AddressOutOfRange(address))?;
        let end = offset
            .checked_add(len as u64)
            .ok_or(Error::AddressOutOfRange(address))?;
        if end > self.bytes.len() as u64 {
            return Err(Error::AddressOutOfRange(address));
        }
        Ok(offset as usize)
    }

    /// Copies bytes in directly, as firmware would write them.
    ///
    /// # Panics
    ///
    /// If the range is outside the memory.
    pub fn load(&mut self, address: u64, data: &[u8]) {
        let at = self
            .offset(address, data.len())
            .expect("load within memory");
        self.bytes[at..at + data.len()].copy_from_slice(data);
    }

    /// Reads bytes directly.
    ///
    /// # Panics
    ///
    /// If the range is outside the memory.
    pub fn bytes(&self, address: u64, len: usize) -> Vec<u8> {
        let at = self.offset(address, len).expect("read within memory");
        self.bytes[at..at + len].to_vec()
    }

    /// Reads a word directly.
    pub fn word(&self, address: u64) -> u32 {
        let b = self.bytes(address, 4);
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }

    /// Writes a word directly.
    pub fn set_word(&mut self, address: u64, value: u32) {
        self.load(address, &value.to_le_bytes());
    }

    /// Fills a range with one byte value.
    pub fn fill(&mut self, address: u64, len: usize, value: u8) {
        let at = self.offset(address, len).expect("fill within memory");
        self.bytes[at..at + len].fill(value);
    }
}

impl MemoryAccess for FlatMemory {
    fn read_block_u32(&mut self, address: u64, out: &mut [u32]) -> Result<()> {
        if !address.is_multiple_of(4) {
            return Err(Error::Unaligned { address, align: 4 });
        }
        let at = self.offset(address, out.len() * 4)?;
        for (i, w) in out.iter_mut().enumerate() {
            let b = &self.bytes[at + 4 * i..at + 4 * i + 4];
            *w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
        self.reads += 1;
        Ok(())
    }

    fn write_block_u32(&mut self, address: u64, data: &[u32]) -> Result<()> {
        if !address.is_multiple_of(4) {
            return Err(Error::Unaligned { address, align: 4 });
        }
        let at = self.offset(address, data.len() * 4)?;
        for (i, w) in data.iter().enumerate() {
            self.bytes[at + 4 * i..at + 4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        self.writes += 1;
        Ok(())
    }
}
