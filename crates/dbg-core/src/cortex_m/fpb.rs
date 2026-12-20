//! Hardware breakpoints in the Flash Patch and Breakpoint unit (FPB).
//!
//! The FPB has a number of instruction address comparators. A comparator that matches
//! the address of an instruction about to execute halts the core with `DFSR.BKPT` set and
//! the PC pointing at that instruction.
//!
//! There are two layouts of the comparator registers:
//!
//! - Version 1 (Cortex-M0, M0+, M3, M4): a comparator holds bits 28:2 of the address and
//!   a `REPLACE` field selecting the lower or upper halfword of that word. Only addresses
//!   below `0x2000_0000` (the code region) can take a breakpoint.
//! - Version 2 (Cortex-M7 and ARMv8-M): a comparator holds bits 31:1 of the address and
//!   an enable bit. Any address can take a breakpoint.

use crate::memory::MemoryAccess;
use crate::{Error, Result};

/// FPB control register.
pub const FP_CTRL: u32 = 0xE000_2000;
/// First comparator register; the others follow at 4-byte intervals.
pub const FP_COMP0: u32 = 0xE000_2008;

/// `FP_CTRL.ENABLE`.
const CTRL_ENABLE: u32 = 1 << 0;
/// `FP_CTRL.KEY`: must be written as one for a write to take effect.
const CTRL_KEY: u32 = 1 << 1;

const COMP_ENABLE: u32 = 1 << 0;
const V1_REPLACE_LOWER: u32 = 0b01 << 30;
const V1_REPLACE_UPPER: u32 = 0b10 << 30;
const V1_ADDRESS_MASK: u32 = 0x1FFF_FFFC;
/// Version 1 comparators only reach the code region.
const V1_LIMIT: u64 = 0x2000_0000;

/// Layout and size of an FPB, from `FP_CTRL`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FpbInfo {
    /// Architecture revision of the comparators: 1 or 2.
    pub revision: u8,
    /// Number of instruction address comparators.
    pub code_comparators: u8,
    /// Number of literal comparators (unused for breakpoints).
    pub literal_comparators: u8,
    /// Whether the unit is enabled.
    pub enabled: bool,
}

impl FpbInfo {
    /// Decodes `FP_CTRL`.
    pub fn from_ctrl(ctrl: u32) -> Self {
        let num_code = ((ctrl >> 4) & 0xF) | (((ctrl >> 12) & 0x7) << 4);
        Self {
            revision: (((ctrl >> 28) & 0xF) as u8) + 1,
            code_comparators: num_code as u8,
            literal_comparators: ((ctrl >> 8) & 0xF) as u8,
            enabled: ctrl & CTRL_ENABLE != 0,
        }
    }

    /// The comparator value that breaks at `address`, or an error if this FPB cannot.
    pub fn comparator_value(&self, address: u64) -> Result<u32> {
        if !address.is_multiple_of(2) {
            return Err(Error::Unaligned { address, align: 2 });
        }
        if self.revision == 1 {
            if address >= V1_LIMIT {
                return Err(Error::InvalidArgument(
                    "this core's FPB can only break on addresses below 0x2000_0000",
                ));
            }
            let replace = if address & 2 == 0 {
                V1_REPLACE_LOWER
            } else {
                V1_REPLACE_UPPER
            };
            Ok((address as u32 & V1_ADDRESS_MASK) | replace | COMP_ENABLE)
        } else {
            let address = u32::try_from(address).map_err(|_| Error::AddressOutOfRange(address))?;
            Ok((address & !1) | COMP_ENABLE)
        }
    }

    /// The breakpoint address a comparator value holds, if it is enabled.
    pub fn decode_comparator(&self, value: u32) -> Option<u64> {
        if value & COMP_ENABLE == 0 {
            return None;
        }
        if self.revision == 1 {
            let base = value & V1_ADDRESS_MASK;
            match value & (0b11 << 30) {
                V1_REPLACE_LOWER => Some(u64::from(base)),
                V1_REPLACE_UPPER => Some(u64::from(base) + 2),
                // REPLACE = 0 remaps instead of breaking; 0b11 breaks on both halfwords.
                0 => None,
                _ => Some(u64::from(base)),
            }
        } else {
            Some(u64::from(value & !1))
        }
    }
}

/// Reads the FPB's layout.
pub fn info(mem: &mut impl MemoryAccess) -> Result<FpbInfo> {
    mem.read_u32(u64::from(FP_CTRL)).map(FpbInfo::from_ctrl)
}

/// Enables or disables the FPB as a whole.
pub fn set_enabled(mem: &mut impl MemoryAccess, enabled: bool) -> Result<()> {
    let value = CTRL_KEY | if enabled { CTRL_ENABLE } else { 0 };
    mem.write_u32(u64::from(FP_CTRL), value)
}

/// Reads every code comparator and returns the breakpoint address each holds.
pub fn read_comparators(mem: &mut impl MemoryAccess, info: &FpbInfo) -> Result<Vec<Option<u64>>> {
    let mut raw = vec![0; usize::from(info.code_comparators)];
    mem.read_block_u32(u64::from(FP_COMP0), &mut raw)?;
    Ok(raw.iter().map(|&v| info.decode_comparator(v)).collect())
}

/// Programs comparator `slot` to break at `address`.
pub fn set_comparator(
    mem: &mut impl MemoryAccess,
    info: &FpbInfo,
    slot: u8,
    address: u64,
) -> Result<()> {
    if slot >= info.code_comparators {
        return Err(Error::InvalidArgument("FPB comparator index out of range"));
    }
    let value = info.comparator_value(address)?;
    mem.write_u32(u64::from(FP_COMP0) + 4 * u64::from(slot), value)
}

/// Disables comparator `slot`.
pub fn clear_comparator(mem: &mut impl MemoryAccess, info: &FpbInfo, slot: u8) -> Result<()> {
    if slot >= info.code_comparators {
        return Err(Error::InvalidArgument("FPB comparator index out of range"));
    }
    mem.write_u32(u64::from(FP_COMP0) + 4 * u64::from(slot), 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_decodes_comparator_counts() {
        // Cortex-M4: six code and two literal comparators, revision 1.
        let m4 = FpbInfo::from_ctrl(0x0000_0260);
        assert_eq!(
            (m4.revision, m4.code_comparators, m4.literal_comparators),
            (1, 6, 2)
        );
        // Cortex-M7: eight code comparators, revision 2.
        let m7 = FpbInfo::from_ctrl(0x1000_0081);
        assert_eq!((m7.revision, m7.code_comparators), (2, 8));
        assert!(m7.enabled);
        // NUM_CODE[6:4] lives in bits 14:12.
        assert_eq!(FpbInfo::from_ctrl(0x0000_1010).code_comparators, 17);
    }

    #[test]
    fn v1_comparators_select_a_halfword() {
        let fpb = FpbInfo::from_ctrl(0x0000_0260);
        assert_eq!(fpb.comparator_value(0x0800_0100).unwrap(), 0x4800_0101);
        assert_eq!(fpb.comparator_value(0x0800_0102).unwrap(), 0x8800_0101);
        assert_eq!(fpb.decode_comparator(0x8800_0101), Some(0x0800_0102));
        assert_eq!(fpb.decode_comparator(0x4800_0100), None, "disabled");
        assert!(fpb.comparator_value(0x2000_0000).is_err());
        assert!(fpb.comparator_value(0x0800_0101).is_err());
    }

    #[test]
    fn v2_comparators_take_any_address() {
        let fpb = FpbInfo::from_ctrl(0x1000_0080);
        assert_eq!(fpb.comparator_value(0x2000_0102).unwrap(), 0x2000_0103);
        assert_eq!(fpb.decode_comparator(0x2000_0103), Some(0x2000_0102));
    }
}
