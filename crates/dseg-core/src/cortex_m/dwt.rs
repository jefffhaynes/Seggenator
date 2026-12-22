//! Data watchpoints in the Data Watchpoint and Trace unit (DWT).
//!
//! A watchpoint halts the core with `DFSR.DWTTRAP` set when a data access matches its
//! address range. The DWT only works while `DEMCR.TRCENA` is set, which
//! [`set_watchpoint`] does.
//!
//! ARMv6-M and ARMv7-M comparators match an address under a mask: the watched range is a
//! naturally aligned power of two in size. ARMv8-M comparators match a single address and
//! access size; larger ranges are not supported here yet.

use super::{Arch, DEMCR_TRCENA, regs};
use crate::memory::MemoryAccess;
use crate::{Error, Result};

/// DWT control register.
pub const DWT_CTRL: u32 = 0xE000_1000;
/// `DWT_DEVARCH`, present on ARMv8-M: `ARCHID` 0x1A02 (the ARMv8-M DWT) with `PRESENT` set
/// reads as [`DEVARCH_V8M`] in its low 21 bits. Reserved (reads as zero) on ARMv7-M.
pub const DWT_DEVARCH: u32 = 0xE000_1FBC;
/// `DWT_DEVARCH` bits 20:0 on an ARMv8-M DWT: `PRESENT` and `ARCHID` 0x1A02.
pub const DEVARCH_V8M: u32 = (1 << 20) | 0x1A02;
/// First comparator's `COMP` register; comparator `n` starts at `DWT_COMP0 + 16 * n`.
pub const DWT_COMP0: u32 = 0xE000_1020;

const MASK_OFFSET: u64 = 4;
const FUNCTION_OFFSET: u64 = 8;
const COMPARATOR_STRIDE: u64 = 16;

/// `DWT_FUNCTION.MATCHED`: the comparator matched since the register was last read.
pub const FUNCTION_MATCHED: u32 = 1 << 24;

/// Which accesses trigger a watchpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WatchKind {
    /// Reads.
    Read,
    /// Writes.
    Write,
    /// Reads and writes.
    ReadWrite,
}

/// Number of comparators the DWT implements.
pub fn comparator_count(mem: &mut impl MemoryAccess) -> Result<u8> {
    Ok((mem.read_u32(u64::from(DWT_CTRL))? >> 28) as u8)
}

fn base(slot: u8) -> u64 {
    u64::from(DWT_COMP0) + COMPARATOR_STRIDE * u64::from(slot)
}

/// The `FUNCTION` and `MASK` values that watch `len` bytes at `address`.
fn encode(arch: Arch, address: u64, len: u32, kind: WatchKind) -> Result<(u32, u32)> {
    if !len.is_power_of_two() {
        return Err(Error::InvalidArgument(
            "watchpoint length must be a power of two",
        ));
    }
    if !address.is_multiple_of(u64::from(len)) {
        return Err(Error::Unaligned {
            address,
            align: len,
        });
    }
    if arch.is_v8m() {
        // MATCH: 0b0100 read or write, 0b0101 write, 0b0110 read. ACTION 0b01: debug event.
        let matching = match kind {
            WatchKind::ReadWrite => 0b0100,
            WatchKind::Write => 0b0101,
            WatchKind::Read => 0b0110,
        };
        let size = match len {
            1 => 0b00,
            2 => 0b01,
            4 => 0b10,
            _ => {
                return Err(Error::InvalidArgument(
                    "ARMv8-M watchpoints cover 1, 2 or 4 bytes",
                ));
            }
        };
        Ok((matching | (0b01 << 4) | (size << 10), 0))
    } else {
        // FUNCTION: 0b0101 read, 0b0110 write, 0b0111 read or write. MASK: log2 of the size.
        let function = match kind {
            WatchKind::Read => 0b0101,
            WatchKind::Write => 0b0110,
            WatchKind::ReadWrite => 0b0111,
        };
        Ok((function, len.trailing_zeros()))
    }
}

/// Programs comparator `slot` to watch `len` bytes at `address`.
pub fn set_watchpoint(
    mem: &mut impl MemoryAccess,
    arch: Arch,
    slot: u8,
    address: u64,
    len: u32,
    kind: WatchKind,
) -> Result<()> {
    if slot >= comparator_count(mem)? {
        return Err(Error::InvalidArgument("DWT comparator index out of range"));
    }
    let comp = u32::try_from(address).map_err(|_| Error::AddressOutOfRange(address))?;
    let (function, mask) = encode(arch, address, len, kind)?;
    let demcr = mem.read_u32(u64::from(regs::DEMCR))?;
    if demcr & DEMCR_TRCENA == 0 {
        mem.write_u32(u64::from(regs::DEMCR), demcr | DEMCR_TRCENA)?;
    }
    let at = base(slot);
    // Disable first so that a half-programmed comparator never matches.
    mem.write_u32(at + FUNCTION_OFFSET, 0)?;
    mem.write_u32(at, comp)?;
    if !arch.is_v8m() {
        mem.write_u32(at + MASK_OFFSET, mask)?;
    }
    mem.write_u32(at + FUNCTION_OFFSET, function)
}

/// Disables comparator `slot`.
pub fn clear_watchpoint(mem: &mut impl MemoryAccess, slot: u8) -> Result<()> {
    mem.write_u32(base(slot) + FUNCTION_OFFSET, 0)
}

/// Reads comparator `slot`'s `FUNCTION` register. Reading clears its `MATCHED` bit.
pub fn function(mem: &mut impl MemoryAccess, slot: u8) -> Result<u32> {
    mem.read_u32(base(slot) + FUNCTION_OFFSET)
}

/// Reads comparator `slot`'s address.
pub fn comparator_address(mem: &mut impl MemoryAccess, slot: u8) -> Result<u64> {
    mem.read_u32(base(slot)).map(u64::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v7m_encoding_uses_a_mask() {
        assert_eq!(
            encode(Arch::V7EM, 0x2000_0010, 8, WatchKind::Write).unwrap(),
            (0b0110, 3)
        );
        assert!(encode(Arch::V7EM, 0x2000_0004, 8, WatchKind::Read).is_err());
        assert!(encode(Arch::V7EM, 0x2000_0000, 6, WatchKind::Read).is_err());
    }

    #[test]
    fn v8m_encoding_uses_match_action_and_size() {
        let (function, _) = encode(Arch::V8MMain, 0x2000_0000, 4, WatchKind::ReadWrite).unwrap();
        assert_eq!(function, 0b0100 | 0b01 << 4 | 0b10 << 10);
        assert!(encode(Arch::V8MMain, 0x2000_0000, 8, WatchKind::Read).is_err());
    }
}
