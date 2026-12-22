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

/// Most `DRW` accesses in one transfer batch: 64 KiB of words.
///
/// A block access goes to the probe as few batches as possible, each holding many
/// auto-increment runs (a `TAR` write and the `DRW` accesses up to the next 1 KiB
/// boundary), so that a probe can carry several runs in one command instead of one run
/// per command: a J-Link clocks about 5 KiB of reads in one `HW_JTAG3` command, a
/// CMSIS-DAP probe keeps its packet queue full from one run to the next, an ST-LINK moves
/// up to 6 KiB in one memory command, and the native protocol fills its 2 KiB frames.
/// The limit only bounds how much host memory one batch takes.
const MAX_BATCH_ACCESSES: usize = 16 * 1024;

/// One auto-increment run of a block access: the `TAR` value and the range of the
/// access's units it covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    tar: u32,
    first: usize,
    count: usize,
}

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

    /// Moves `count` units of `size` (a `CSW.Size` value) starting at `address`, in as few
    /// transfer batches as [`MAX_BATCH_ACCESSES`] allows. Each batch writes `CSW` if it
    /// changed, then, for each auto-increment run in it, `TAR` and the run's `DRW`
    /// accesses, which `access(i)` gives for unit `i`. Values read are appended to
    /// `reads`.
    fn transfer_units(
        &mut self,
        address: u64,
        count: usize,
        size: u32,
        access: impl Fn(usize) -> ApOp,
        reads: &mut Vec<u32>,
    ) -> Result<()> {
        let runs = runs(address, count, 1 << size)?;
        let csw = self.csw_prot | CSW_ADDRINC_SINGLE | size;
        let mut rest = runs.as_slice();
        while !rest.is_empty() {
            let mut take = 0;
            let mut accesses = 0;
            for run in rest {
                if take > 0 && accesses + run.count > MAX_BATCH_ACCESSES {
                    break;
                }
                take += 1;
                accesses += run.count;
            }
            let (batch, later) = rest.split_at(take);
            let mut ops = Vec::with_capacity(1 + batch.len() + accesses);
            if self.csw != Some(csw) {
                ops.push(ApOp::write(self.regs + CSW, csw));
            }
            for run in batch {
                ops.push(ApOp::write(self.regs + TAR, run.tar));
                ops.extend((run.first..run.first + run.count).map(&access));
            }
            self.csw = None;
            self.dp.transfer_ap(self.ap, &ops, reads)?;
            self.csw = Some(csw);
            rest = later;
        }
        Ok(())
    }

    /// Reads `count` units of `size` (a `CSW.Size` value) and returns the raw `DRW` values.
    fn read_units(&mut self, address: u64, count: usize, size: u32) -> Result<Vec<u32>> {
        let mut reads = Vec::with_capacity(count);
        let drw = ApOp::read(self.regs + DRW);
        self.transfer_units(address, count, size, |_| drw, &mut reads)?;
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
        let drw = self.regs + DRW;
        self.transfer_units(
            address,
            count,
            size,
            |i| ApOp::write(drw, value(i)),
            &mut Vec::new(),
        )
    }
}

/// Splits `count` accesses of `unit` bytes starting at `address` into runs that stay
/// within one auto-increment block.
fn runs(address: u64, count: usize, unit: u32) -> Result<Vec<Run>> {
    if !address.is_multiple_of(u64::from(unit)) {
        return Err(Error::Unaligned {
            address,
            align: unit,
        });
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    let last = (count as u64 - 1)
        .checked_mul(u64::from(unit))
        .and_then(|offset| address.checked_add(offset))
        .ok_or(Error::AddressOutOfRange(address))?;
    if last > u64::from(u32::MAX) {
        return Err(Error::AddressOutOfRange(last));
    }
    let mut runs = Vec::new();
    let mut first = 0;
    while first < count {
        let at = address + u64::from(unit) * first as u64;
        let room = ((AUTOINC_BLOCK - at % AUTOINC_BLOCK) / u64::from(unit)) as usize;
        let n = room.min(count - first);
        runs.push(Run {
            tar: at as u32,
            first,
            count: n,
        });
        first += n;
    }
    Ok(runs)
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

    use dseg_proto::{Access, Port, ProbeInfo, TransferOp, Wire};

    use super::*;
    use crate::sim::{SIM_AP_IDR, SimTarget};

    fn connected() -> DebugPort<SimTarget> {
        let mut dp = DebugPort::new(SimTarget::new());
        dp.connect_swd().unwrap();
        dp.power_up(Duration::from_millis(100)).unwrap();
        dp
    }

    /// A probe that keeps every transfer batch it is given, then runs it on a simulated
    /// target.
    struct Batches {
        target: SimTarget,
        batches: Vec<Vec<TransferOp>>,
    }

    impl Probe for Batches {
        fn info(&mut self) -> Result<ProbeInfo> {
            self.target.info()
        }
        fn set_clock(&mut self, hz: u32) -> Result<u32> {
            self.target.set_clock(hz)
        }
        fn connect(&mut self, wire: Wire) -> Result<()> {
            self.target.connect(wire)
        }
        fn disconnect(&mut self) -> Result<()> {
            self.target.disconnect()
        }
        fn swj_sequence(&mut self, bit_count: u16, bits: &[u8]) -> Result<()> {
            self.target.swj_sequence(bit_count, bits)
        }
        fn transfer(&mut self, ops: &[TransferOp], reads: &mut Vec<u32>) -> Result<()> {
            self.batches.push(ops.to_vec());
            self.target.transfer(ops, reads)
        }
        fn set_reset(&mut self, asserted: bool) -> Result<()> {
            self.target.set_reset(asserted)
        }
        fn target_voltage(&mut self) -> Result<u16> {
            self.target.target_voltage()
        }
    }

    fn recording() -> DebugPort<Batches> {
        let mut dp = DebugPort::new(Batches {
            target: SimTarget::new(),
            batches: Vec::new(),
        });
        dp.connect_swd().unwrap();
        dp.power_up(Duration::from_millis(100)).unwrap();
        dp.probe().batches.clear();
        dp
    }

    /// The `TAR` values written in `batch`.
    fn tar_writes(batch: &[TransferOp]) -> Vec<u32> {
        batch
            .iter()
            .filter_map(|op| match (op.port, op.address, op.access) {
                (Port::Ap, 0x4, Access::Write(tar)) => Some(tar),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn many_1kib_runs_go_to_the_probe_as_one_batch() {
        let mut dp = recording();
        // 16 KiB from 256 bytes into a 1 KiB block: 17 auto-increment runs.
        let start = 0x2000_0100u32;
        let data: Vec<u32> = (0..4096).map(|i| 0x5A00_0000 ^ (i * 0x0001_0203)).collect();
        {
            let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
            mem.write_block_u32(u64::from(start), &data).unwrap();
            let mut back = vec![0; data.len()];
            mem.read_block_u32(u64::from(start), &mut back).unwrap();
            assert_eq!(back, data);
        }
        let batches = &dp.probe().batches;
        // One batch for the write and one for the read.
        assert_eq!(batches.len(), 2, "{} batches", batches.len());
        let expected: Vec<u32> = std::iter::once(start)
            .chain((1..17).map(|k| 0x2000_0000 + 0x400 * k))
            .collect();
        for batch in batches {
            assert_eq!(tar_writes(batch), expected);
        }
        // CSW, then a TAR write per run; the read batch needs no CSW write, since the
        // write batch left CSW as it needs.
        assert_eq!(batches[0].len(), 1 + 17 + 4096);
        assert_eq!(batches[1].len(), 17 + 4096);
    }

    #[test]
    fn long_blocks_are_split_into_bounded_batches() {
        let mut dp = recording();
        // 80 KiB: more than one batch takes.
        let mut back = vec![0; 20 * 1024];
        MemAp::new(&mut dp, ApAddress::V1(0))
            .read_block_u32(0x2000_0000, &mut back)
            .unwrap();
        let batches = &dp.probe().batches;
        let reads: Vec<usize> = batches
            .iter()
            .map(|b| b.iter().filter(|op| op.is_read()).count())
            .collect();
        assert_eq!(reads, [MAX_BATCH_ACCESSES, 20 * 1024 - MAX_BATCH_ACCESSES]);
        // Every batch starts its runs on a 1 KiB boundary here, so each holds one TAR
        // write per KiB.
        assert_eq!(tar_writes(&batches[0]).len(), 64);
        assert_eq!(tar_writes(&batches[1]).len(), 16);
    }

    #[test]
    fn runs_split_at_each_1kib_boundary() {
        let runs = runs(0x2000_03F8, 260, 4).unwrap();
        assert_eq!(
            runs,
            [
                Run {
                    tar: 0x2000_03F8,
                    first: 0,
                    count: 2
                },
                Run {
                    tar: 0x2000_0400,
                    first: 2,
                    count: 256
                },
                Run {
                    tar: 0x2000_0800,
                    first: 258,
                    count: 2
                },
            ]
        );
        let bytes = super::runs(0x2000_03FF, 3, 1).unwrap();
        assert_eq!(
            bytes.iter().map(|r| (r.tar, r.count)).collect::<Vec<_>>(),
            [(0x2000_03FF, 1), (0x2000_0400, 2)]
        );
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
