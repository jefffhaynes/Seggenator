//! CMSIS-Pack flash algorithms, as the flash layer runs them.
//!
//! Silicon vendors ship flash programming code for their chips in CMSIS-Packs as FLM
//! files: ELF images holding position-independent code (`PrgCode`), its data
//! (`PrgData`), and a `FlashDevice` structure (`DevDscr`) describing the flash. Reading
//! FLM files and pack descriptions is `dseg-pack`'s job; this module holds what was read
//! ([`CmsisAlgorithm`]), where a chip uses it ([`CmsisFlashRegion`]), and runs it as a
//! [`FlashDriver`] ([`CmsisFlash`]).
//!
//! An algorithm is copied into target RAM behind a `BKPT` header and called with the
//! FLM convention: R0 to R3 hold the arguments, R9 the static
//! base (the address of `PrgData`, which code built with read-write position
//! independence reaches through R9), LR the `BKPT` to return to.
//!
//! Each run follows the order Keil MDK and pyOCD use: `Init` with the operation (erase or
//! program) before a batch of calls, `UnInit` after it, and `UnInit` before flash is read
//! back, because some algorithms (external QSPI flash especially) leave flash unreadable
//! through the bus while initialised.

use std::sync::Arc;
use std::time::Duration;

use super::{FlashDriver, Operation, call_routine, halt};
use crate::memory::MemoryAccess;
use crate::target::{MemoryKind, MemoryRegion};
use crate::{Error, Result};

/// Entry points of a flash algorithm, as offsets from the start of its image.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Entries {
    /// `int Init(unsigned long adr, unsigned long clk, unsigned long fnc)`.
    pub init: Option<u32>,
    /// `int UnInit(unsigned long fnc)`.
    pub uninit: Option<u32>,
    /// `int EraseChip(void)`.
    pub erase_chip: Option<u32>,
    /// `int EraseSector(unsigned long adr)`.
    pub erase_sector: u32,
    /// `int ProgramPage(unsigned long adr, unsigned long sz, unsigned char *buf)`.
    pub program_page: u32,
}

/// A run of equally sized sectors: from `offset` (relative to the start of the flash)
/// up to the next run's offset, or the end of the flash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SectorRun {
    /// Offset of the first sector from the start of the flash.
    pub offset: u32,
    /// Size of each sector in bytes.
    pub size: u32,
}

/// A flash algorithm read from an FLM file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CmsisAlgorithm {
    /// Name from the algorithm's `FlashDevice` description, such as
    /// `STM32F4xx 1MB Flash`.
    pub name: String,
    /// `PrgCode` followed by `PrgData`, with zero-initialised data as zeros. Offset 0 is
    /// the start of `PrgCode`; the code is position-independent.
    pub image: Vec<u8>,
    /// Offset of `PrgData` in [`image`](Self::image), which becomes the static base.
    pub data_offset: u32,
    /// The entry points.
    pub entries: Entries,
    /// Size of the flash the algorithm programs, in bytes.
    pub size: u32,
    /// Most bytes one `ProgramPage` call takes.
    pub page_size: u32,
    /// Value of erased bytes, usually 0xFF.
    pub erased_value: u8,
    /// How long `ProgramPage` may take, in milliseconds.
    pub program_timeout_ms: u32,
    /// How long `EraseSector` may take, in milliseconds.
    pub erase_timeout_ms: u32,
    /// The sector layout, by increasing offset.
    pub sectors: Vec<SectorRun>,
}

impl CmsisAlgorithm {
    /// Start and size of the sector holding `offset` (from the start of the flash).
    pub fn sector_at(&self, offset: u32) -> Option<(u32, u32)> {
        if offset >= self.size {
            return None;
        }
        let index = self.sectors.iter().rposition(|run| run.offset <= offset)?;
        let run = self.sectors[index];
        if run.size == 0 {
            return None;
        }
        let start = run.offset + (offset - run.offset) / run.size * run.size;
        Some((start, run.size))
    }

    /// Memory regions of uniform sector size covering `size` bytes of this flash from
    /// `start`, named `name`.
    pub fn regions(&self, name: &str, start: u32, size: u32) -> Vec<MemoryRegion> {
        let size = size.min(self.size);
        let mut regions = Vec::new();
        for (i, run) in self.sectors.iter().enumerate() {
            let end = self
                .sectors
                .get(i + 1)
                .map_or(self.size, |next| next.offset)
                .min(size);
            if run.offset >= end || run.size == 0 {
                continue;
            }
            regions.push(MemoryRegion {
                erase_size: Some(run.size),
                ..MemoryRegion::new(
                    name,
                    MemoryKind::Flash,
                    u64::from(start) + u64::from(run.offset),
                    u64::from(end - run.offset),
                )
            });
        }
        regions
    }

    /// Where the algorithm goes in a RAM window of `ram_size` bytes at `ram_start`: a
    /// `BKPT` header, the image, a stack, then a buffer for one page.
    pub fn place(&self, ram_start: u32, ram_size: u32) -> Result<Placement> {
        let too_small = || {
            Error::Flash(format!(
                "the flash algorithm \"{}\" does not fit in the {ram_size} bytes of RAM at \
                 {ram_start:#010x} it may use",
                self.name
            ))
        };
        let base = ram_start.checked_add(7).ok_or_else(too_small)? & !7;
        let end = ram_start.checked_add(ram_size).ok_or_else(too_small)?;
        let code = base + HEADER_LEN;
        let image_end = code
            .checked_add(self.image.len() as u32)
            .map(|e| (e + 7) & !7)
            .filter(|&e| e <= end)
            .ok_or_else(too_small)?;
        let available = end - image_end;
        if available < MIN_STACK + 4 {
            return Err(too_small());
        }
        let page = self.page_size.max(4);
        let stack = MAX_STACK.min(available.saturating_sub(page).max(MIN_STACK));
        let buffer_len = page.min(available - stack) & !3;
        let stack_top = (image_end + stack) & !7;
        Ok(Placement {
            load_address: base,
            code,
            static_base: code + self.data_offset,
            stack_top,
            buffer: stack_top,
            buffer_len,
        })
    }
}

/// Bytes ahead of the code: two `BKPT` instructions for called functions to return to,
/// padded so that the code keeps 8-byte alignment.
const HEADER_LEN: u32 = 8;

/// The smallest stack an algorithm gets.
const MIN_STACK: u32 = 256;

/// The largest stack an algorithm gets when RAM allows.
const MAX_STACK: u32 = 2048;

/// Where a placed algorithm lives in target RAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Placement {
    /// Address of the `BKPT` header that calls return to.
    pub load_address: u32,
    /// Address of the image (offset 0 of `PrgCode`).
    pub code: u32,
    /// Value for R9: the address of `PrgData`.
    pub static_base: u32,
    /// Initial stack pointer.
    pub stack_top: u32,
    /// Address of the page buffer.
    pub buffer: u32,
    /// Size of the page buffer in bytes.
    pub buffer_len: u32,
}

/// A flash algorithm and the part of the address space it programs, as a chip
/// description lists it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CmsisFlashRegion {
    /// First address the algorithm programs; sector offsets count from here, and `Init`
    /// gets it.
    pub start: u32,
    /// Bytes from `start` the algorithm programs.
    pub size: u32,
    /// The algorithm.
    pub algorithm: Arc<CmsisAlgorithm>,
    /// Start of the RAM the algorithm may use.
    pub ram_start: u32,
    /// Size of the RAM the algorithm may use.
    pub ram_size: u32,
}

impl CmsisFlashRegion {
    fn contains(&self, address: u32) -> bool {
        address >= self.start && address - self.start < self.size
    }
}

/// Header words: `BKPT #0` four times.
const HEADER: [u32; 2] = [0xBE00_BE00, 0xBE00_BE00];

/// Smallest time allowed for `Init` and `UnInit`.
const INIT_TIMEOUT: Duration = Duration::from_secs(2);
/// Smallest time allowed for one `ProgramPage`.
const MIN_PROGRAM_TIMEOUT: Duration = Duration::from_millis(500);
/// Smallest time allowed for one `EraseSector`.
const MIN_ERASE_TIMEOUT: Duration = Duration::from_secs(1);
/// Time allowed for `EraseChip`.
const ERASE_CHIP_TIMEOUT: Duration = Duration::from_secs(120);

/// A [`FlashDriver`] that runs CMSIS flash algorithms: one per region, loaded into RAM
/// when its region is first touched.
#[derive(Debug)]
pub struct CmsisFlash {
    regions: Vec<(CmsisFlashRegion, Placement)>,
    /// The region whose algorithm is in RAM.
    loaded: Option<usize>,
    /// The operation the loaded algorithm was initialised for.
    initialised: Option<Operation>,
    /// Value passed as `clk` to `Init`; 0 lets the algorithm assume its reset clock.
    clock_hz: u32,
}

impl CmsisFlash {
    /// A driver for `regions`. Fails if an algorithm does not fit its RAM.
    pub fn new(regions: &[CmsisFlashRegion]) -> Result<Self> {
        let regions = regions
            .iter()
            .map(|r| {
                let placement = r.algorithm.place(r.ram_start, r.ram_size)?;
                Ok((r.clone(), placement))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            regions,
            loaded: None,
            initialised: None,
            clock_hz: 0,
        })
    }

    fn region_of(&self, address: u32) -> Result<usize> {
        self.regions
            .iter()
            .position(|(r, _)| r.contains(address))
            .ok_or_else(|| Error::Flash(format!("no flash algorithm covers {address:#010x}")))
    }

    /// Calls the loaded algorithm's function at `offset` and checks its result.
    fn call(
        &mut self,
        mem: &mut dyn MemoryAccess,
        function: &'static str,
        offset: u32,
        args: [u32; 4],
        timeout: Duration,
    ) -> Result<()> {
        let index = self.loaded.expect("an algorithm is loaded");
        let placement = self.regions[index].1;
        let result = call_routine(
            mem,
            placement.code + offset,
            args,
            Some(placement.static_base),
            placement.stack_top,
            placement.load_address,
            timeout,
        )
        .map_err(|e| match e {
            Error::Flash(message) => Error::Flash(format!(
                "{function} of the flash algorithm \"{}\": {message}",
                self.regions[index].0.algorithm.name
            )),
            other => other,
        })?;
        match result {
            0 => Ok(()),
            code => Err(Error::FlashAlgorithm { function, code }),
        }
    }

    /// Ends the operation the loaded algorithm was initialised for, if any.
    fn finish(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        let (Some(index), Some(operation)) = (self.loaded, self.initialised.take()) else {
            return Ok(());
        };
        match self.regions[index].0.algorithm.entries.uninit {
            Some(pc) => self.call(mem, "UnInit", pc, [operation as u32, 0, 0, 0], INIT_TIMEOUT),
            None => Ok(()),
        }
    }

    /// Makes region `index`'s algorithm the loaded one, initialised for `operation`.
    fn prepare(
        &mut self,
        mem: &mut dyn MemoryAccess,
        index: usize,
        operation: Operation,
    ) -> Result<()> {
        if self.loaded != Some(index) {
            self.finish(mem)?;
            let (region, placement) = &self.regions[index];
            mem.write_block_u32(u64::from(placement.load_address), &HEADER)?;
            mem.write_bytes(u64::from(placement.code), &region.algorithm.image)?;
            self.loaded = Some(index);
        }
        if self.initialised == Some(operation) {
            return Ok(());
        }
        self.finish(mem)?;
        let region = &self.regions[index].0;
        let start = region.start;
        if let Some(pc) = region.algorithm.entries.init {
            let args = [start, self.clock_hz, operation as u32, 0];
            self.call(mem, "Init", pc, args, INIT_TIMEOUT)?;
        }
        self.initialised = Some(operation);
        Ok(())
    }

    fn erase_timeout(&self, index: usize) -> Duration {
        let ms = self.regions[index].0.algorithm.erase_timeout_ms;
        Duration::from_millis(u64::from(ms)).max(MIN_ERASE_TIMEOUT)
    }

    fn program_timeout(&self, index: usize) -> Duration {
        let ms = self.regions[index].0.algorithm.program_timeout_ms;
        Duration::from_millis(u64::from(ms)).max(MIN_PROGRAM_TIMEOUT)
    }

    /// Erases sector by sector `[address, address + len)` of region `index`.
    fn erase_sectors(
        &mut self,
        mem: &mut dyn MemoryAccess,
        index: usize,
        address: u32,
        len: u32,
    ) -> Result<()> {
        let region = self.regions[index].0.clone();
        let pc = region.algorithm.entries.erase_sector;
        let end = address.saturating_add(len).min(region.start + region.size);
        let mut at = address;
        while at < end {
            let (offset, size) =
                region
                    .algorithm
                    .sector_at(at - region.start)
                    .ok_or_else(|| {
                        Error::Flash(format!(
                            "{at:#010x} lies in no sector of the flash algorithm \"{}\"",
                            region.algorithm.name
                        ))
                    })?;
            let sector = region.start + offset;
            let timeout = self.erase_timeout(index);
            self.call(mem, "EraseSector", pc, [sector, 0, 0, 0], timeout)?;
            at = sector + size;
        }
        Ok(())
    }
}

impl FlashDriver for CmsisFlash {
    fn write_unit(&self) -> u32 {
        self.regions
            .iter()
            .map(|(r, p)| r.algorithm.page_size.min(p.buffer_len))
            .max()
            .unwrap_or(4)
            .max(1)
    }

    fn max_program_len(&self) -> u32 {
        self.write_unit()
    }

    fn erased_value(&self, address: u32) -> u8 {
        self.region_of(address)
            .map_or(0xFF, |i| self.regions[i].0.algorithm.erased_value)
    }

    fn begin(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        halt(mem)?;
        // Whatever was in RAM may have changed since the last run.
        self.loaded = None;
        self.initialised = None;
        Ok(())
    }

    fn prepare_read(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        self.finish(mem)
    }

    fn erase(&mut self, mem: &mut dyn MemoryAccess, address: u32, len: u32) -> Result<()> {
        let index = self.region_of(address)?;
        self.prepare(mem, index, Operation::Erase)?;
        self.erase_sectors(mem, index, address, len)
    }

    fn erase_all(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        for index in 0..self.regions.len() {
            self.prepare(mem, index, Operation::Erase)?;
            let region = &self.regions[index].0;
            match region.algorithm.entries.erase_chip {
                Some(pc) => self.call(mem, "EraseChip", pc, [0; 4], ERASE_CHIP_TIMEOUT)?,
                None => {
                    let (start, size) = (region.start, region.size);
                    self.erase_sectors(mem, index, start, size)?;
                }
            }
        }
        Ok(())
    }

    fn program(&mut self, mem: &mut dyn MemoryAccess, address: u32, data: &[u8]) -> Result<()> {
        let index = self.region_of(address)?;
        self.prepare(mem, index, Operation::Program)?;
        let (region, placement) = &self.regions[index];
        let pc = region.algorithm.entries.program_page;
        let page = region.algorithm.page_size.min(placement.buffer_len).max(4) as usize;
        let buffer = placement.buffer;
        let timeout = self.program_timeout(index);
        let mut offset = 0usize;
        while offset < data.len() {
            let at = address + offset as u32;
            // Keep each call inside one page.
            let in_page = page - (at as usize % page);
            let chunk = &data[offset..data.len().min(offset + in_page)];
            mem.write_bytes(u64::from(buffer), chunk)?;
            let args = [at, chunk.len() as u32, buffer, 0];
            self.call(mem, "ProgramPage", pc, args, timeout)?;
            offset += chunk.len();
        }
        Ok(())
    }

    fn end(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        self.finish(mem)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn algorithm() -> CmsisAlgorithm {
        CmsisAlgorithm {
            name: "Test".into(),
            image: vec![0; 0x100],
            data_offset: 0xF0,
            entries: Entries {
                init: Some(0x10),
                uninit: Some(0x20),
                erase_chip: None,
                erase_sector: 0x30,
                program_page: 0x40,
            },
            size: 0x10_0000,
            page_size: 0x400,
            erased_value: 0xFF,
            program_timeout_ms: 100,
            erase_timeout_ms: 1000,
            sectors: vec![
                SectorRun {
                    offset: 0,
                    size: 0x4000,
                },
                SectorRun {
                    offset: 0x1_0000,
                    size: 0x1_0000,
                },
                SectorRun {
                    offset: 0x2_0000,
                    size: 0x2_0000,
                },
            ],
        }
    }

    #[test]
    fn sectors_follow_the_runs() {
        let a = algorithm();
        assert_eq!(a.sector_at(0x0), Some((0, 0x4000)));
        assert_eq!(a.sector_at(0x7FFF), Some((0x4000, 0x4000)));
        assert_eq!(a.sector_at(0x1_2345), Some((0x1_0000, 0x1_0000)));
        assert_eq!(a.sector_at(0x5_0000), Some((0x4_0000, 0x2_0000)));
        assert_eq!(a.sector_at(0x10_0000), None);
    }

    #[test]
    fn regions_have_uniform_sectors_and_stop_at_the_size() {
        let regions = algorithm().regions("Flash", 0x0800_0000, 0x8_0000);
        let spans: Vec<(u64, u64, Option<u32>)> = regions
            .iter()
            .map(|r| (r.start, r.size, r.erase_size))
            .collect();
        assert_eq!(
            spans,
            [
                (0x0800_0000, 0x1_0000, Some(0x4000)),
                (0x0801_0000, 0x1_0000, Some(0x1_0000)),
                (0x0802_0000, 0x6_0000, Some(0x2_0000)),
            ]
        );
    }

    #[test]
    fn placement_leaves_room_for_stack_and_one_page() {
        let p = algorithm().place(0x2000_0000, 0x1000).unwrap();
        assert_eq!(p.load_address, 0x2000_0000);
        assert_eq!(p.code, 0x2000_0008);
        assert_eq!(p.static_base, 0x2000_00F8);
        assert_eq!(p.buffer, p.stack_top);
        assert_eq!(p.buffer_len, 0x400);
        assert!(p.stack_top - 0x2000_0108 >= MIN_STACK);
        assert!(p.buffer + p.buffer_len <= 0x2000_1000);

        // Little RAM shrinks the buffer before the stack.
        let p = algorithm().place(0x2000_0000, 0x300).unwrap();
        assert_eq!(p.buffer_len, 0x300 - 0x108 - MIN_STACK);
        assert!(algorithm().place(0x2000_0000, 0x180).is_err());
    }
}
