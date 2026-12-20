//! Memory access through a MEM-AP.

use super::dp::{ApAddress, ApOp, DebugPort};
use crate::memory::MemoryAccess;
use crate::{Error, Probe, Result};

/// MEM-AP register offsets within an ADIv5 access port.
///
/// In an ADIv6 access port the same registers sit [`APV2_OFFSET`](mem_ap_regs::APV2_OFFSET)
/// bytes higher.
pub mod mem_ap_regs {
    /// Control/status word.
    pub const CSW: u16 = 0x00;
    /// Transfer address.
    pub const TAR: u16 = 0x04;
    /// Data read/write.
    pub const DRW: u16 = 0x0C;
    /// Configuration.
    pub const CFG: u16 = 0xF4;
    /// Debug base address.
    pub const BASE: u16 = 0xF8;
    /// Identification.
    pub const IDR: u16 = 0xFC;
    /// Offset of the MEM-AP registers in an ADIv6 access port.
    pub const APV2_OFFSET: u16 = 0xD00;
}

use mem_ap_regs::{APV2_OFFSET, BASE, CSW, DRW, IDR, TAR};

/// `CSW.Size` values.
const CSW_SIZE_BYTE: u32 = 0b000;
const CSW_SIZE_HALFWORD: u32 = 0b001;
const CSW_SIZE_WORD: u32 = 0b010;
/// `CSW.AddrInc` for single auto-increment.
const CSW_ADDRINC_SINGLE: u32 = 0b01 << 4;
/// Default `CSW[31:24]`: privileged data access by the debugger, as Cortex-M AHB-APs expect.
const CSW_DEFAULT_PROT: u32 = 0x2300_0000;

/// Auto-increment is only guaranteed to carry within a 1 KiB block of `TAR`.
const AUTOINC_BLOCK: u64 = 0x400;

/// Memory access through one MEM-AP of a [`DebugPort`].
#[derive(Debug)]
pub struct MemAp<'dp, P> {
    dp: &'dp mut DebugPort<P>,
    ap: ApAddress,
    regs: u16,
    csw_prot: u32,
    csw: Option<u32>,
}

impl<'dp, P: Probe> MemAp<'dp, P> {
    /// Uses the MEM-AP at `ap`.
    pub fn new(dp: &'dp mut DebugPort<P>, ap: ApAddress) -> Self {
        let regs = match ap {
            ApAddress::V1(_) => 0,
            ApAddress::V2(_) => APV2_OFFSET,
        };
        Self {
            dp,
            ap,
            regs,
            csw_prot: CSW_DEFAULT_PROT,
            csw: None,
        }
    }

    /// Replaces the protection and master-type bits (`CSW[31:8]`) sent with every access.
    pub fn with_csw_prot(mut self, bits: u32) -> Self {
        self.csw_prot = bits & !0xFF;
        self.csw = None;
        self
    }

    /// The access port's address.
    pub fn address(&self) -> ApAddress {
        self.ap
    }

    /// The debug port behind this access port.
    pub fn debug_port(&mut self) -> &mut DebugPort<P> {
        self.csw = None;
        self.dp
    }

    /// Reads the access port's identification register.
    pub fn idr(&mut self) -> Result<u32> {
        self.dp.read_ap(self.ap, self.regs + IDR)
    }

    /// Reads the access port's `BASE` register: the debug base address (the ROM table).
    pub fn base(&mut self) -> Result<u32> {
        self.dp.read_ap(self.ap, self.regs + BASE)
    }

    /// Splits `count` accesses of `unit` bytes starting at `address` into runs that stay
    /// within one auto-increment block, calling `run(ap, address, first_index, count)` for
    /// each.
    fn for_each_run(
        &mut self,
        address: u64,
        count: usize,
        unit: u32,
        mut run: impl FnMut(&mut Self, u32, usize, usize) -> Result<()>,
    ) -> Result<()> {
        if !address.is_multiple_of(u64::from(unit)) {
            return Err(Error::Unaligned {
                address,
                align: unit,
            });
        }
        if count == 0 {
            return Ok(());
        }
        let last = (count as u64 - 1)
            .checked_mul(u64::from(unit))
            .and_then(|offset| address.checked_add(offset))
            .ok_or(Error::AddressOutOfRange(address))?;
        if last > u64::from(u32::MAX) {
            return Err(Error::AddressOutOfRange(last));
        }
        let mut index = 0;
        while index < count {
            let at = address + u64::from(unit) * index as u64;
            let room = ((AUTOINC_BLOCK - at % AUTOINC_BLOCK) / u64::from(unit)) as usize;
            let n = room.min(count - index);
            run(self, at as u32, index, n)?;
            index += n;
        }
        Ok(())
    }

    /// Builds the batch for one run: `CSW` if it changed, `TAR`, then the data operations.
    fn batch(&self, size: u32, tar: u32, data: impl Iterator<Item = ApOp>) -> (Vec<ApOp>, u32) {
        let csw = self.csw_prot | CSW_ADDRINC_SINGLE | size;
        let mut ops = Vec::with_capacity(2 + data.size_hint().0);
        if self.csw != Some(csw) {
            ops.push(ApOp::write(self.regs + CSW, csw));
        }
        ops.push(ApOp::write(self.regs + TAR, tar));
        ops.extend(data);
        (ops, csw)
    }

    fn run_batch(&mut self, ops: &[ApOp], csw: u32, reads: &mut Vec<u32>) -> Result<()> {
        self.csw = None;
        self.dp.transfer_ap(self.ap, ops, reads)?;
        self.csw = Some(csw);
        Ok(())
    }

    /// Reads `count` units of `size` (a `CSW.Size` value) and returns the raw `DRW` values.
    fn read_units(&mut self, address: u64, count: usize, size: u32) -> Result<Vec<u32>> {
        let unit = 1u32 << size;
        let mut reads = Vec::with_capacity(count);
        let drw = self.regs + DRW;
        self.for_each_run(address, count, unit, |ap, tar, _, n| {
            let (ops, csw) = ap.batch(size, tar, std::iter::repeat_n(ApOp::read(drw), n));
            ap.run_batch(&ops, csw, &mut reads)
        })?;
        if reads.len() != count {
            return Err(Error::UnexpectedResponse {
                what: "a block read with the wrong length",
            });
        }
        Ok(reads)
    }

    /// Writes units of `size` (a `CSW.Size` value); `value(i)` gives the `DRW` value of the
    /// unit at index `i`, already placed on its byte lanes.
    fn write_units(
        &mut self,
        address: u64,
        count: usize,
        size: u32,
        value: impl Fn(usize) -> u32,
    ) -> Result<()> {
        let unit = 1u32 << size;
        let drw = self.regs + DRW;
        self.for_each_run(address, count, unit, |ap, tar, index, n| {
            let data = (index..index + n).map(|i| ApOp::write(drw, value(i)));
            let (ops, csw) = ap.batch(size, tar, data);
            ap.run_batch(&ops, csw, &mut Vec::new())
        })
    }
}

/// Bit offset of the byte lane that carries `address` in a 32-bit `DRW` value.
fn lane(address: u64) -> u32 {
    8 * (address as u32 & 3)
}

impl<P: Probe> MemoryAccess for MemAp<'_, P> {
    fn recover(&mut self) -> Result<()> {
        self.dp.clear_sticky_errors()
    }

    fn read_block_u32(&mut self, address: u64, out: &mut [u32]) -> Result<()> {
        let reads = self.read_units(address, out.len(), CSW_SIZE_WORD)?;
        out.copy_from_slice(&reads);
        Ok(())
    }

    fn write_block_u32(&mut self, address: u64, data: &[u32]) -> Result<()> {
        self.write_units(address, data.len(), CSW_SIZE_WORD, |i| data[i])
    }

    fn read_block_u16(&mut self, address: u64, out: &mut [u16]) -> Result<()> {
        let reads = self.read_units(address, out.len(), CSW_SIZE_HALFWORD)?;
        for (i, (slot, raw)) in out.iter_mut().zip(reads).enumerate() {
            *slot = (raw >> lane(address + 2 * i as u64)) as u16;
        }
        Ok(())
    }

    fn write_block_u16(&mut self, address: u64, data: &[u16]) -> Result<()> {
        self.write_units(address, data.len(), CSW_SIZE_HALFWORD, |i| {
            u32::from(data[i]) << lane(address + 2 * i as u64)
        })
    }

    fn read_block_u8(&mut self, address: u64, out: &mut [u8]) -> Result<()> {
        let reads = self.read_units(address, out.len(), CSW_SIZE_BYTE)?;
        for (i, (slot, raw)) in out.iter_mut().zip(reads).enumerate() {
            *slot = (raw >> lane(address + i as u64)) as u8;
        }
        Ok(())
    }

    fn write_block_u8(&mut self, address: u64, data: &[u8]) -> Result<()> {
        self.write_units(address, data.len(), CSW_SIZE_BYTE, |i| {
            u32::from(data[i]) << lane(address + i as u64)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::sim::{SIM_AP_IDR, SimTarget};

    fn connected() -> DebugPort<SimTarget> {
        let mut dp = DebugPort::new(SimTarget::new());
        dp.connect_swd().unwrap();
        dp.power_up(Duration::from_millis(100)).unwrap();
        dp
    }

    #[test]
    fn reads_the_ap_identification() {
        let mut dp = connected();
        assert_eq!(
            MemAp::new(&mut dp, ApAddress::V1(0)).idr().unwrap(),
            SIM_AP_IDR
        );
    }

    #[test]
    fn block_transfers_cross_1kib_boundaries() {
        let mut dp = connected();
        let data: Vec<u32> = (0..600).map(|i| 0xA500_0000 | i).collect();
        let start = 0x2000_0300;
        {
            let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
            mem.write_block_u32(start, &data).unwrap();
            let mut back = vec![0; data.len()];
            mem.read_block_u32(start, &mut back).unwrap();
            assert_eq!(back, data);
        }
        let sim = dp.probe();
        // Word 64 is the first one past the 1 KiB boundary at 0x2000_0400.
        assert_eq!(sim.peek(0x2000_0400), data[64]);
        assert_eq!(sim.peek(0x2000_0800), data[320]);
        assert_eq!(sim.peek(0x2000_0300 + 4 * 599), data[599]);
    }

    #[test]
    fn single_words_and_bytes() {
        let mut dp = connected();
        let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
        mem.write_u32(0x2000_0010, 0x4433_2211).unwrap();
        mem.write_u32(0x2000_0014, 0x8877_6655).unwrap();
        assert_eq!(mem.read_u32(0x2000_0014).unwrap(), 0x8877_6655);
        let mut bytes = [0u8; 5];
        mem.read_bytes(0x2000_0011, &mut bytes).unwrap();
        assert_eq!(bytes, [0x22, 0x33, 0x44, 0x55, 0x66]);
    }

    #[test]
    fn byte_and_halfword_accesses_use_their_lanes() {
        let mut dp = connected();
        let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
        mem.write_u32(0x2000_0020, 0x4433_2211).unwrap();
        mem.write_block_u8(0x2000_0021, &[0xAA, 0xBB]).unwrap();
        assert_eq!(mem.read_u32(0x2000_0020).unwrap(), 0x44BB_AA11);
        mem.write_block_u16(0x2000_0022, &[0xCCDD]).unwrap();
        assert_eq!(mem.read_u32(0x2000_0020).unwrap(), 0xCCDD_AA11);
        let mut half = [0u16; 2];
        mem.read_block_u16(0x2000_0020, &mut half).unwrap();
        assert_eq!(half, [0xAA11, 0xCCDD]);
        let mut bytes = [0u8; 3];
        mem.read_block_u8(0x2000_0021, &mut bytes).unwrap();
        assert_eq!(bytes, [0xAA, 0xDD, 0xCC]);
    }

    #[test]
    fn unaligned_byte_ranges_split_into_head_body_and_tail() {
        let mut dp = connected();
        let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
        let data: Vec<u8> = (0..23).collect();
        mem.write_bytes(0x2000_0101, &data).unwrap();
        let mut back = vec![0; 23];
        mem.read_bytes(0x2000_0101, &mut back).unwrap();
        assert_eq!(back, data);
        assert_eq!(mem.read_u32(0x2000_0104).unwrap(), 0x0605_0403);
        assert_eq!(
            mem.read_u32(0x2000_0100).unwrap() & 0xFF,
            0,
            "byte before untouched"
        );
    }

    #[test]
    fn bad_addresses_are_refused() {
        let mut dp = connected();
        let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
        assert!(matches!(
            mem.read_u32(0x2000_0002),
            Err(Error::Unaligned { .. })
        ));
        assert!(matches!(
            mem.read_u32(0x1_0000_0000),
            Err(Error::AddressOutOfRange(_))
        ));
        assert!(matches!(
            mem.read_block_u32(0xFFFF_FFFC, &mut [0; 2]),
            Err(Error::AddressOutOfRange(_))
        ));
    }
}
