//! RP2040: identification, memory map, its second core and the flash driver.
//!
//! The RP2040 has two Cortex-M0+ cores, each behind its own debug port on a multi-drop
//! SWD bus: `TARGETSEL` 0x0100_2927 selects core 0 and 0x1100_2927 core 1. `CHIP_ID` at
//! `0x4000_0000` holds the revision (bits 31:28), the part (bits 27:12, 2 for the RP2040)
//! and the JEP106 manufacturer (bits 11:0, 0x927 for Raspberry Pi).
//!
//! Flash is an external QSPI chip mapped at `0x1000_0000` through the XIP cache; its size
//! depends on the board, so the memory map shows the whole 16 MiB window. The driver
//! programs it by calling the boot ROM's flash functions, found through the ROM function
//! table (pointer at `0x14`, entries of a two-letter code and an address, both 16-bit,
//! ending with a zero code):
//!
//! | code | function                                                   |
//! |------|------------------------------------------------------------|
//! | `IF` | `connect_internal_flash()`                                 |
//! | `EX` | `flash_exit_xip()`                                         |
//! | `RE` | `flash_range_erase(offset, count, block_size, block_cmd)`  |
//! | `RP` | `flash_range_program(offset, data, count)`                 |
//! | `FC` | `flash_flush_cache()`                                      |
//! | `CX` | `flash_enter_cmd_xip()`                                    |
//!
//! After programming, flash is left readable through XIP with plain read commands; the
//! second-stage boot loader sets up fast reads again on the next reset.
//!
//! A system reset (`AIRCR.SYSRESETREQ`) resets only the processor cores of the RP2040, so
//! DMA channels and the watchdog that the firmware started keep running through the reset
//! before flashing. Before calling the boot ROM, the driver stops every DMA channel (DMA at
//! `0x5000_0000`: each channel's `AL1_CTRL` at `0x40 * n + 0x10`, `CHAN_ABORT` at
//! `+0x444`), so that none writes over its code and buffer in RAM, and turns the
//! watchdog off (`CTRL` at `0x4005_8000`, `ENABLE` in bit 30), so that it does not reset
//! the chip part way through an erase.

use std::time::Duration;

use super::{Identity, try_read};
use crate::flash::{self, FlashDriver, Workspace, stub};
use crate::memory::MemoryAccess;
use crate::target::{MemoryKind, MemoryRegion, Target};
use crate::{Error, Probe, Result};

/// `TARGETSEL` of core 0's debug port.
pub const TARGETSEL_CORE0: u32 = 0x0100_2927;
/// `TARGETSEL` of core 1's debug port.
pub const TARGETSEL_CORE1: u32 = 0x1100_2927;
/// `DPIDR` of the RP2040's debug ports.
pub const DPIDR: u32 = 0x0BC1_2477;

const CHIP_ID: u32 = 0x4000_0000;
const WATCHDOG_CTRL: u32 = 0x4005_8000;
const WATCHDOG_CTRL_ENABLE: u32 = 1 << 30;
const WATCHDOG_CTRL_TRIGGER: u32 = 1 << 31;
const DMA_BASE: u32 = 0x5000_0000;
const DMA_CHANNELS: u32 = 12;
/// Spacing of the DMA channels' register blocks.
const DMA_CHANNEL_STRIDE: u32 = 0x40;
/// A channel's control register through its first alias, whose writes do not start a
/// transfer.
const DMA_AL1_CTRL: u32 = 0x10;
const DMA_CTRL_EN: u32 = 1;
const DMA_CHAN_ABORT: u32 = 0x5000_0444;
const XIP_BASE: u32 = 0x1000_0000;
const XIP_WINDOW: u32 = 0x0100_0000;
const ROM_FUNC_TABLE: u64 = 0x14;

/// Recognises an RP2040 from `CHIP_ID`, or returns `None`.
pub fn identify<P: Probe>(target: &mut Target<P>) -> Result<Option<Identity>> {
    let Some(id) = try_read(target, CHIP_ID)? else {
        return Ok(None);
    };
    if id & 0x0FFF_FFFF != 0x0000_2927 {
        return Ok(None);
    }
    Ok(Some(describe()))
}

fn describe() -> Identity {
    Identity {
        name: "RP2040".into(),
        family: Some("rp2040".into()),
        vendor: Some("Raspberry Pi".into()),
        memory: vec![
            MemoryRegion::new("Boot ROM", MemoryKind::Rom, 0, 0x4000),
            MemoryRegion {
                erase_size: Some(4096),
                ..MemoryRegion::new(
                    "XIP flash (external QSPI; size depends on the board)",
                    MemoryKind::Flash,
                    u64::from(XIP_BASE),
                    u64::from(XIP_WINDOW),
                )
            },
            MemoryRegion::new("SRAM", MemoryKind::Ram, 0x2000_0000, 264 * 1024),
            MemoryRegion::new(
                "Peripherals",
                MemoryKind::Peripheral,
                0x4000_0000,
                0x2000_0000,
            ),
            MemoryRegion::new("SIO", MemoryKind::Peripheral, 0xD000_0000, 0x1000),
            MemoryRegion::new(
                "Cortex-M system",
                MemoryKind::Peripheral,
                0xE000_0000,
                0x1000_0000,
            ),
        ],
        guarded: Vec::new(),
        flash_algorithms: Vec::new(),
        source: None,
    }
}

/// Addresses of the boot ROM flash functions.
#[derive(Clone, Copy, Debug)]
struct RomFunctions {
    connect_internal_flash: u32,
    exit_xip: u32,
    range_erase: u32,
    range_program: u32,
    flush_cache: u32,
    enter_cmd_xip: u32,
}

/// State of the flash interface, as far as the driver has changed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Untouched: whatever the boot loader or firmware set up.
    Untouched,
    /// Taking serial commands; XIP reads do not work.
    Commands,
    /// XIP with plain read commands.
    CommandXip,
}

/// Erasing one 64 KiB block takes up to about 2 s on common QSPI parts.
const ERASE_TIMEOUT: Duration = Duration::from_secs(4);
/// Programming 4 KiB (16 pages of up to 3 ms each) plus call overhead.
const PROGRAM_TIMEOUT: Duration = Duration::from_secs(1);
const SHORT_TIMEOUT: Duration = Duration::from_millis(500);

/// The RP2040 flash driver. See the [module docs](self).
#[derive(Debug)]
pub struct Rp2040Flash {
    workspace: Workspace,
    functions: Option<RomFunctions>,
    mode: Mode,
}

impl Rp2040Flash {
    /// A driver using RAM at `workspace`.
    pub fn new(workspace: Workspace) -> Self {
        Self {
            workspace,
            functions: None,
            mode: Mode::Untouched,
        }
    }

    fn functions(&self) -> Result<RomFunctions> {
        self.functions
            .ok_or_else(|| Error::Flash("the RP2040 flash driver was not started".into()))
    }

    fn call(
        &self,
        mem: &mut dyn MemoryAccess,
        pc: u32,
        args: [u32; 4],
        timeout: Duration,
    ) -> Result<()> {
        let ws = self.workspace;
        flash::call_function(mem, pc, args, ws.stack_top, ws.code, timeout).map(drop)
    }

    fn enter_commands(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        if self.mode != Mode::Commands {
            let f = self.functions()?;
            self.call(mem, f.connect_internal_flash, [0; 4], SHORT_TIMEOUT)?;
            self.call(mem, f.exit_xip, [0; 4], SHORT_TIMEOUT)?;
            self.mode = Mode::Commands;
        }
        Ok(())
    }

    fn enter_xip(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        if self.mode != Mode::CommandXip {
            self.enter_commands(mem)?;
            let f = self.functions()?;
            self.call(mem, f.flush_cache, [0; 4], SHORT_TIMEOUT)?;
            self.call(mem, f.enter_cmd_xip, [0; 4], SHORT_TIMEOUT)?;
            self.mode = Mode::CommandXip;
        }
        Ok(())
    }

    fn offset(address: u32) -> Result<u32> {
        address
            .checked_sub(XIP_BASE)
            .filter(|&o| o < XIP_WINDOW)
            .ok_or_else(|| Error::Flash(format!("{address:#010x} is not in RP2040 flash")))
    }
}

/// Turns the watchdog off and stops every DMA channel. See the [module docs](self).
fn stop_watchdog_and_dma(mem: &mut dyn MemoryAccess) -> Result<()> {
    let ctrl = mem.read_u32(u64::from(WATCHDOG_CTRL))?;
    if ctrl & WATCHDOG_CTRL_ENABLE != 0 {
        mem.write_u32(
            u64::from(WATCHDOG_CTRL),
            ctrl & !(WATCHDOG_CTRL_ENABLE | WATCHDOG_CTRL_TRIGGER),
        )?;
    }
    // Each channel is disabled before the abort, so that neither it nor a channel chained
    // to it can be triggered again (the RP2350's erratum RP2350-E5 calls for this, and it
    // does no harm on the RP2040). By the RP2040's erratum RP2040-E13, CHAN_ABORT can read as
    // clear while writes already under way still complete; they finish within a few
    // cycles, long before the next debug access. A completion interrupt the abort may
    // raise is not taken: the boot ROM functions run with PRIMASK set.
    for channel in 0..DMA_CHANNELS {
        let address = u64::from(DMA_BASE + channel * DMA_CHANNEL_STRIDE + DMA_AL1_CTRL);
        let ctrl = mem.read_u32(address)?;
        if ctrl & DMA_CTRL_EN != 0 {
            mem.write_u32(address, ctrl & !DMA_CTRL_EN)?;
        }
    }
    let all = (1 << DMA_CHANNELS) - 1;
    mem.write_u32(u64::from(DMA_CHAN_ABORT), all)?;
    flash::poll(
        mem,
        DMA_CHAN_ABORT,
        SHORT_TIMEOUT,
        "the DMA channels to stop",
        |pending| pending & all == 0,
    )
    .map(drop)
}

/// Reads the boot ROM function table.
fn lookup(mem: &mut dyn MemoryAccess) -> Result<RomFunctions> {
    let mut pointer = [0u8; 2];
    mem.read_bytes(ROM_FUNC_TABLE, &mut pointer)?;
    let table = u64::from(u16::from_le_bytes(pointer));
    let mut bytes = vec![0u8; 256];
    mem.read_bytes(table, &mut bytes)?;
    let entries: Vec<(u16, u16)> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|e| {
            (
                u16::from_le_bytes([e[0], e[1]]),
                u16::from_le_bytes([e[2], e[3]]),
            )
        })
        .take_while(|&(code, _)| code != 0)
        .collect();
    let find = |name: &str| {
        let b = name.as_bytes();
        let code = u16::from(b[0]) | (u16::from(b[1]) << 8);
        entries
            .iter()
            .find(|&&(c, _)| c == code)
            .map(|&(_, address)| u32::from(address))
            .ok_or_else(|| {
                Error::Flash(format!(
                    "the RP2040 boot ROM function table has no '{name}' function"
                ))
            })
    };
    Ok(RomFunctions {
        connect_internal_flash: find("IF")?,
        exit_xip: find("EX")?,
        range_erase: find("RE")?,
        range_program: find("RP")?,
        flush_cache: find("FC")?,
        enter_cmd_xip: find("CX")?,
    })
}

impl FlashDriver for Rp2040Flash {
    fn write_unit(&self) -> u32 {
        256
    }

    fn max_program_len(&self) -> u32 {
        self.workspace.buffer_len
    }

    fn begin(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        flash::halt(mem)?;
        stop_watchdog_and_dma(mem)?;
        // Only the breakpoint word is needed: ROM functions return to it.
        mem.write_block_u32(u64::from(self.workspace.code), &stub::CODE[..1])?;
        self.functions = Some(lookup(mem)?);
        self.mode = Mode::Untouched;
        Ok(())
    }

    fn prepare_read(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        // XIP may not be set up at all, for example when the core was halted at reset
        // before the second-stage boot loader ran, so always set up plain XIP reads.
        self.enter_xip(mem)
    }

    fn erase(&mut self, mem: &mut dyn MemoryAccess, address: u32, len: u32) -> Result<()> {
        self.enter_commands(mem)?;
        let f = self.functions()?;
        // 64 KiB block erases (command 0xD8) where aligned, 4 KiB sector erases elsewhere.
        self.call(
            mem,
            f.range_erase,
            [Self::offset(address)?, len, 1 << 16, 0xD8],
            ERASE_TIMEOUT,
        )
    }

    fn program(&mut self, mem: &mut dyn MemoryAccess, address: u32, data: &[u8]) -> Result<()> {
        self.enter_commands(mem)?;
        let ws = self.workspace;
        mem.write_bytes(u64::from(ws.buffer), data)?;
        let f = self.functions()?;
        self.call(
            mem,
            f.range_program,
            [Self::offset(address)?, ws.buffer, data.len() as u32, 0],
            PROGRAM_TIMEOUT,
        )
    }

    fn end(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        if self.mode == Mode::Commands {
            self.enter_xip(mem)?;
        }
        Ok(())
    }
}
