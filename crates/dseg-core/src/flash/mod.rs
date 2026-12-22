//! Flash programming.
//!
//! [`program`] writes an image into flash through a [`FlashDriver`]. It works out which
//! sectors the image touches, keeps the bytes of those sectors that the image does not
//! cover (so programming a small image never wipes its neighbours), skips sectors that
//! already hold the right bytes, then erases, programs and reads back.
//!
//! Drivers for specific chips live in [`crate::chips`] and are found with
//! [`chips::flash_driver`](crate::chips::flash_driver). Drivers that run code on the
//! target use [`call_function`] and the copy routine in [`stub`]. [`FlashLoader`] runs
//! flash algorithms that follow the CMSIS-Pack (FLM) calling convention, and
//! [`cmsis::CmsisFlash`] is the driver for chips described by CMSIS-Packs, running the
//! vendor's own algorithms.

mod algorithm;
pub mod cmsis;
pub mod stub;

use std::collections::BTreeMap;
use std::time::Duration;

pub use algorithm::{FlashAlgorithm, FlashLoader, Operation};

use crate::cortex_m::{CoreRegister, CortexM, XPSR_THUMB};
use crate::memory::MemoryAccess;
use crate::target::{MemoryKind, MemoryRegion};
use crate::{Error, Result};

/// A chip's flash controller, as [`program`] drives it.
///
/// Calls arrive in this order: [`begin`](Self::begin), then any mix of
/// [`prepare_read`](Self::prepare_read), [`erase`](Self::erase),
/// [`erase_all`](Self::erase_all) and [`program`](Self::program), then
/// [`end`](Self::end). Every call gets the same memory path, through the core that runs
/// any code the driver needs; that core is halted by `begin` and stays halted between
/// calls.
pub trait FlashDriver: Send {
    /// Programming granularity in bytes: [`program`](Self::program) gets addresses and
    /// lengths that are multiples of it.
    fn write_unit(&self) -> u32;

    /// Most bytes one [`program`](Self::program) call takes.
    fn max_program_len(&self) -> u32;

    /// Value of an erased byte at `address`: 0xFF for most flash.
    fn erased_value(&self, _address: u32) -> u8 {
        0xFF
    }

    /// Halts the core, loads any code the driver needs and unlocks the controller.
    fn begin(&mut self, mem: &mut dyn MemoryAccess) -> Result<()>;

    /// Makes flash contents readable through the bus. Called before reading flash.
    fn prepare_read(&mut self, _mem: &mut dyn MemoryAccess) -> Result<()> {
        Ok(())
    }

    /// Erases whole sectors covering `[address, address + len)`.
    fn erase(&mut self, mem: &mut dyn MemoryAccess, address: u32, len: u32) -> Result<()>;

    /// Erases all of the chip's main flash.
    fn erase_all(&mut self, _mem: &mut dyn MemoryAccess) -> Result<()> {
        Err(Error::Unsupported("erasing the whole flash of this chip"))
    }

    /// Programs `data` at `address`, which must be erased.
    fn program(&mut self, mem: &mut dyn MemoryAccess, address: u32, data: &[u8]) -> Result<()>;

    /// Locks the controller again and leaves flash readable.
    fn end(&mut self, mem: &mut dyn MemoryAccess) -> Result<()>;

    /// Called between the sector reads of the compare and verify phases, which can take
    /// a while in all, for drivers that must keep something alive meanwhile, such as a
    /// watchdog the firmware left running that cannot be stopped.
    fn keep_alive(&mut self, _mem: &mut dyn MemoryAccess) -> Result<()> {
        Ok(())
    }
}

/// What [`program`] should do besides writing the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgramOptions {
    /// Read the programmed sectors back and compare them with the image.
    pub verify: bool,
    /// Leave sectors alone that already hold the right bytes.
    pub skip_unchanged: bool,
    /// Erase the whole flash first, instead of the sectors the image touches. Bytes
    /// outside the image are lost.
    pub erase_all: bool,
}

impl Default for ProgramOptions {
    fn default() -> Self {
        Self {
            verify: true,
            skip_unchanged: true,
            erase_all: false,
        }
    }
}

/// Phase of [`program`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Phase {
    /// Reading what the touched sectors hold now.
    Compare,
    /// Erasing.
    Erase,
    /// Programming.
    Program,
    /// Reading back.
    Verify,
}

/// Progress of [`program`]: bytes done and bytes in all of the current phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// The phase.
    pub phase: Phase,
    /// Bytes done.
    pub done: u64,
    /// Bytes in the phase.
    pub total: u64,
}

/// What [`program`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Bytes written to flash (erased bytes that stay erased are not written).
    pub bytes_programmed: u64,
    /// Sectors erased one by one; zero after a whole-flash erase.
    pub sectors_erased: u32,
    /// Sectors left alone because they already held the right bytes.
    pub sectors_skipped: u32,
    /// Whether every sector the image touches matched it when read back: the programmed
    /// sectors after programming, and the skipped ones when they were compared.
    pub verified: bool,
}

/// One sector the image touches.
#[derive(Debug)]
struct Sector {
    start: u32,
    /// Value of an erased byte.
    erased: u8,
    /// The bytes the sector should end up holding.
    desired: Vec<u8>,
    /// Which bytes the image sets.
    covered: Vec<bool>,
    /// What the sector holds now, if it was read.
    current: Option<Vec<u8>>,
}

impl Sector {
    fn fully_covered(&self) -> bool {
        self.covered.iter().all(|&c| c)
    }

    fn len(&self) -> u32 {
        self.desired.len() as u32
    }
}

/// Erases fewer bytes than this together, so that progress moves often enough.
const ERASE_GROUP: u32 = 64 * 1024;

/// Writes `image` (pairs of address and bytes) into the flash regions of `memory` through
/// `driver`, reporting progress as it goes.
///
/// Every byte of the image must fall in a [`MemoryKind::Flash`] region with an erase size.
pub fn program(
    mem: &mut dyn MemoryAccess,
    driver: &mut dyn FlashDriver,
    memory: &[MemoryRegion],
    image: &[(u32, &[u8])],
    options: &ProgramOptions,
    progress: &mut dyn FnMut(Progress),
) -> Result<Outcome> {
    let mut sectors = plan(memory, image, &|address| driver.erased_value(address))?;
    driver.begin(mem)?;
    let result = run(mem, driver, &mut sectors, options, progress);
    let ended = driver.end(mem);
    let outcome = result?;
    ended?;
    Ok(outcome)
}

/// Finds the sectors `image` touches and fills in their desired contents; bytes the image
/// does not set start out as `erased` gives them.
fn plan(
    memory: &[MemoryRegion],
    image: &[(u32, &[u8])],
    erased: &dyn Fn(u32) -> u8,
) -> Result<BTreeMap<u32, Sector>> {
    let mut sectors = BTreeMap::new();
    for &(address, data) in image {
        let mut offset = 0usize;
        while offset < data.len() {
            let at = address.checked_add(offset as u32).ok_or_else(|| {
                Error::Flash("the image runs past the end of the address space".into())
            })?;
            let (start, size) = sector_of(memory, at)?;
            let sector = sectors.entry(start).or_insert_with(|| Sector {
                start,
                erased: erased(start),
                desired: vec![erased(start); size as usize],
                covered: vec![false; size as usize],
                current: None,
            });
            let from = (at - start) as usize;
            let n = (size as usize - from).min(data.len() - offset);
            sector.desired[from..from + n].copy_from_slice(&data[offset..offset + n]);
            sector.covered[from..from + n].fill(true);
            offset += n;
        }
    }
    Ok(sectors)
}

/// Start and size of the flash sector holding `address`.
fn sector_of(memory: &[MemoryRegion], address: u32) -> Result<(u32, u32)> {
    let region = memory
        .iter()
        .find(|r| r.kind == MemoryKind::Flash && r.contains(u64::from(address)))
        .ok_or_else(|| Error::Flash(format!("image data at {address:#010x} is outside flash")))?;
    let size = region.erase_size.ok_or_else(|| {
        Error::Flash(format!(
            "{} has no known sector size, so it cannot be programmed",
            region.name
        ))
    })?;
    let start = region.start as u32;
    Ok((start + (address - start) / size * size, size))
}

fn run(
    mem: &mut dyn MemoryAccess,
    driver: &mut dyn FlashDriver,
    sectors: &mut BTreeMap<u32, Sector>,
    options: &ProgramOptions,
    progress: &mut dyn FnMut(Progress),
) -> Result<Outcome> {
    let mut outcome = Outcome::default();

    // Compare: read the sectors whose current bytes matter.
    let to_read: Vec<u32> = sectors
        .values()
        .filter(|s| options.skip_unchanged || (!options.erase_all && !s.fully_covered()))
        .map(|s| s.start)
        .collect();
    if !to_read.is_empty() {
        driver.prepare_read(mem)?;
        let total: u64 = to_read.iter().map(|a| u64::from(sectors[a].len())).sum();
        let mut done = 0;
        progress(Progress {
            phase: Phase::Compare,
            done,
            total,
        });
        for start in to_read {
            let sector = sectors.get_mut(&start).expect("planned sector");
            let mut current = vec![0; sector.desired.len()];
            driver.keep_alive(mem)?;
            mem.read_bytes(u64::from(start), &mut current)?;
            if !options.erase_all {
                // Keep what the image does not cover.
                for (i, byte) in current.iter().enumerate() {
                    if !sector.covered[i] {
                        sector.desired[i] = *byte;
                    }
                }
            }
            sector.current = Some(current);
            done += u64::from(sector.len());
            progress(Progress {
                phase: Phase::Compare,
                done,
                total,
            });
        }
    }

    // Decide what to touch.
    let mut work: Vec<u32> = Vec::new();
    for sector in sectors.values() {
        if !options.erase_all
            && options.skip_unchanged
            && sector.current.as_ref() == Some(&sector.desired)
        {
            outcome.sectors_skipped += 1;
        } else {
            work.push(sector.start);
        }
    }

    // Erase.
    if options.erase_all {
        progress(Progress {
            phase: Phase::Erase,
            done: 0,
            total: 1,
        });
        driver.erase_all(mem)?;
        progress(Progress {
            phase: Phase::Erase,
            done: 1,
            total: 1,
        });
    } else {
        let needs_erase: Vec<(u32, u32)> = work
            .iter()
            .map(|start| &sectors[start])
            .filter(|s| {
                let erased = s
                    .current
                    .as_ref()
                    .is_some_and(|c| c.iter().all(|&b| b == s.erased));
                !erased
            })
            .map(|s| (s.start, s.len()))
            .collect();
        let total: u64 = needs_erase.iter().map(|&(_, len)| u64::from(len)).sum();
        let mut done = 0;
        if total > 0 {
            progress(Progress {
                phase: Phase::Erase,
                done,
                total,
            });
        }
        for (start, len) in group(&needs_erase) {
            driver.erase(mem, start, len)?;
            done += u64::from(len);
            progress(Progress {
                phase: Phase::Erase,
                done,
                total,
            });
        }
        outcome.sectors_erased = needs_erase.len() as u32;
    }

    // Program.
    let unit = driver.write_unit().max(1) as usize;
    let max = (driver.max_program_len() as usize / unit * unit).max(unit);
    let mut chunks: Vec<(u32, &[u8])> = Vec::new();
    for start in &work {
        let sector = &sectors[start];
        for (i, chunk) in sector.desired.chunks(max).enumerate() {
            if let Some((from, to)) = programmed_span(chunk, unit, sector.erased) {
                let address = sector.start + (i * max + from) as u32;
                chunks.push((address, &chunk[from..to]));
            }
        }
    }
    let total: u64 = chunks.iter().map(|(_, d)| d.len() as u64).sum();
    let mut done = 0;
    if total > 0 {
        progress(Progress {
            phase: Phase::Program,
            done,
            total,
        });
    }
    for (address, data) in chunks {
        driver.program(mem, address, data)?;
        done += data.len() as u64;
        progress(Progress {
            phase: Phase::Program,
            done,
            total,
        });
    }
    outcome.bytes_programmed = total;

    // Verify. The sectors left alone were read in the compare phase and matched then.
    if options.verify && !work.is_empty() {
        driver.prepare_read(mem)?;
        let total: u64 = work.iter().map(|a| u64::from(sectors[a].len())).sum();
        let mut done = 0;
        progress(Progress {
            phase: Phase::Verify,
            done,
            total,
        });
        for start in &work {
            let sector = &sectors[start];
            let mut actual = vec![0; sector.desired.len()];
            driver.keep_alive(mem)?;
            mem.read_bytes(u64::from(sector.start), &mut actual)?;
            if let Some(i) = (0..actual.len()).find(|&i| actual[i] != sector.desired[i]) {
                return Err(Error::Flash(format!(
                    "verify failed at {:#010x}: expected {:#04x}, read {:#04x}",
                    sector.start + i as u32,
                    sector.desired[i],
                    actual[i]
                )));
            }
            done += u64::from(sector.len());
            progress(Progress {
                phase: Phase::Verify,
                done,
                total,
            });
        }
    }
    outcome.verified = options.verify;
    Ok(outcome)
}

/// Joins adjacent sectors into runs of up to [`ERASE_GROUP`] bytes (a larger sector is a
/// run of its own).
fn group(sectors: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &(start, len) in sectors {
        match runs.last_mut() {
            Some((s, l)) if *s + *l == start && *l + len <= ERASE_GROUP => *l += len,
            _ => runs.push((start, len)),
        }
    }
    runs
}

/// The part of `chunk` that needs programming, widened to whole units: `None` if every
/// byte is `erased`.
fn programmed_span(chunk: &[u8], unit: usize, erased: u8) -> Option<(usize, usize)> {
    let first = chunk.iter().position(|&b| b != erased)?;
    let last = chunk.iter().rposition(|&b| b != erased)?;
    let from = first / unit * unit;
    let to = ((last / unit) + 1) * unit;
    Some((from, to.min(chunk.len())))
}

/// Where a driver keeps code, stack and data in target RAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Workspace {
    /// Load address of the code, word-aligned.
    pub code: u32,
    /// Initial stack pointer; the stack grows down towards the code.
    pub stack_top: u32,
    /// Data buffer.
    pub buffer: u32,
    /// Size of the data buffer in bytes.
    pub buffer_len: u32,
}

impl Workspace {
    /// Bytes of RAM a workspace takes.
    pub const SIZE: u32 = 0x2000;

    /// A workspace at the start of RAM at `ram`: code first, a stack of almost 4 KiB, then
    /// a 4 KiB buffer. Uses [`SIZE`](Self::SIZE) bytes; what was there is overwritten.
    pub fn at(ram: u32) -> Self {
        Self {
            code: ram,
            stack_top: ram + 0x1000,
            buffer: ram + 0x1000,
            buffer_len: 0x1000,
        }
    }
}

/// Calls the function at `pc` on a halted core with up to four arguments and waits for
/// it to return to `return_to` (which must hold a `BKPT` instruction, like the first word
/// of [`stub::CODE`]). Interrupts are masked with `PRIMASK` while it runs. Returns R0.
pub fn call_function(
    mem: &mut dyn MemoryAccess,
    pc: u32,
    args: [u32; 4],
    stack_top: u32,
    return_to: u32,
    timeout: Duration,
) -> Result<u32> {
    call_routine(mem, pc, args, None, stack_top, return_to, timeout)
}

/// [`call_function`], also setting R9 to `static_base` when given, as code built with
/// read-write position independence (CMSIS flash algorithms) expects.
pub fn call_routine(
    mem: &mut dyn MemoryAccess,
    pc: u32,
    args: [u32; 4],
    static_base: Option<u32>,
    stack_top: u32,
    return_to: u32,
    timeout: Duration,
) -> Result<u32> {
    let mut core = CortexM::new(mem).with_timeout(timeout);
    let setup = [
        (CoreRegister::R0, args[0]),
        (CoreRegister::R1, args[1]),
        (CoreRegister::R2, args[2]),
        (CoreRegister::R3, args[3]),
        (CoreRegister::Sp, stack_top),
        (CoreRegister::Lr, return_to | 1),
        (CoreRegister::Pc, pc & !1),
        (CoreRegister::Xpsr, XPSR_THUMB),
        (CoreRegister::Primask, 1),
    ];
    for (reg, value) in setup {
        core.write_core_reg(reg, value)?;
    }
    if let Some(sb) = static_base {
        core.write_core_reg(CoreRegister::R9, sb)?;
    }
    core.clear_dfsr()?;
    core.resume()?;
    if let Err(e) = core.wait_for_halt() {
        // Leave the core halted for whatever comes next.
        let _ = core.halt();
        return Err(match e {
            Error::Timeout(_) => Error::Flash(format!(
                "the routine at {pc:#010x} did not return within {} ms",
                timeout.as_millis()
            )),
            other => other,
        });
    }
    let stopped_at = core.read_core_reg(CoreRegister::Pc)?;
    if stopped_at != return_to & !1 {
        return Err(Error::Flash(format!(
            "the routine at {pc:#010x} stopped at {stopped_at:#010x} instead of returning \
             (a fault or a breakpoint)"
        )));
    }
    core.read_core_reg(CoreRegister::R0)
}

/// Halts the core reached through `mem`.
pub(crate) fn halt(mem: &mut dyn MemoryAccess) -> Result<()> {
    CortexM::new(mem).halt()
}

/// Waits until `done` accepts the word at `address`, or fails with a [`Error::Flash`]
/// naming `what`.
pub(crate) fn poll(
    mem: &mut dyn MemoryAccess,
    address: u32,
    timeout: Duration,
    what: &str,
    mut done: impl FnMut(u32) -> bool,
) -> Result<u32> {
    let start = std::time::Instant::now();
    loop {
        let value = mem.read_u32(u64::from(address))?;
        if done(value) {
            return Ok(value);
        }
        if start.elapsed() >= timeout {
            return Err(Error::Flash(format!(
                "timed out after {} ms waiting for {what} (register {address:#010x} = {value:#010x})",
                timeout.as_millis()
            )));
        }
        std::thread::sleep(Duration::from_micros(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flash(start: u64, size: u64, erase: u32) -> MemoryRegion {
        MemoryRegion {
            erase_size: Some(erase),
            ..MemoryRegion::new("FLASH", MemoryKind::Flash, start, size)
        }
    }

    #[test]
    fn plans_cover_every_touched_sector() {
        let memory = [flash(0, 0x10_000, 0x1000)];
        let data = vec![0xAA; 0x1800];
        let sectors = plan(&memory, &[(0x0F00, &data)], &|_| 0xFF).unwrap();
        let starts: Vec<u32> = sectors.keys().copied().collect();
        assert_eq!(starts, [0x0000, 0x1000, 0x2000]);
        assert!(!sectors[&0x0000].fully_covered());
        assert!(sectors[&0x1000].fully_covered());
        assert_eq!(sectors[&0x2000].desired[0x6FF], 0xAA);
        assert_eq!(sectors[&0x2000].desired[0x700], 0xFF);
    }

    #[test]
    fn data_outside_flash_is_refused() {
        let memory = [flash(0, 0x1000, 0x1000)];
        let err = plan(&memory, &[(0x0FFE, &[1, 2, 3, 4])], &|_| 0xFF).unwrap_err();
        assert!(err.to_string().contains("0x00001000"), "{err}");
    }

    #[test]
    fn programmed_spans_skip_erased_ends() {
        let mut chunk = vec![0xFF; 64];
        assert_eq!(programmed_span(&chunk, 4, 0xFF), None);
        chunk[5] = 0;
        chunk[17] = 0;
        assert_eq!(programmed_span(&chunk, 4, 0xFF), Some((4, 20)));
        assert_eq!(programmed_span(&chunk, 256, 0xFF), Some((0, 64)));
        // Flash that erases to zero needs the ones programmed instead.
        assert_eq!(programmed_span(&chunk, 4, 0x00), Some((0, 64)));
        assert_eq!(programmed_span(&[0; 8], 4, 0x00), None);
    }

    #[test]
    fn erase_groups_join_neighbours() {
        let sectors = [
            (0x0000, 0x4000),
            (0x4000, 0x4000),
            (0x10_000, 0x10_000),
            (0x20_000, 0x20_000),
        ];
        assert_eq!(
            group(&sectors),
            [(0x0000, 0x8000), (0x10_000, 0x10_000), (0x20_000, 0x20_000)]
        );
    }
}
