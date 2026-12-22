//! nRF52: identification, memory map, guarded ranges and the flash driver.
//!
//! Register addresses follow the nRF52 product specifications: the FICR at `0x1000_0000`
//! (`CODEPAGESIZE` at `+0x010`, `CODESIZE` at `+0x014`, `INFO.PART` at `+0x100`,
//! `INFO.RAM` at `+0x10C`), the UICR at `0x1000_1000`, and the NVMC at `0x4001_E000`
//! (`READY` at `+0x400`, `CONFIG` at `+0x504`, `ERASEPAGE` at `+0x508`, `ERASEALL` at
//! `+0x50C`, `ERASEUICR` at `+0x514`).
//!
//! The NVMC programs one word at a time and does not stall the bus while it is busy, so
//! the driver runs the copy routine of [`crate::flash::stub`], which waits for `READY`
//! between words. Some nRF52 engineering samples fail NVMC operations started by the
//! debugger while the CPU runs (erratum 184), so the core is halted first.
//!
//! The watchdog (`WDT` at `0x4001_0000`: `RUNSTATUS` at `+0x400`, `CRV` at `+0x504`,
//! `RREN` at `+0x508`, reload requests `RR[n]` from `+0x600`) cannot be stopped once
//! started, and a soft reset leaves it running. When the firmware left it running, the
//! driver reloads it before each page erase, each program call and each sector read, so
//! that it does not reset the chip part way through: it counts while the copy routine
//! runs, and also while the CPU is halted if the firmware set `CONFIG.HALT` to run.

use std::time::Duration;

use super::{Identity, try_read};
use crate::flash::{self, FlashDriver, Workspace, stub};
use crate::memory::MemoryAccess;
use crate::target::{GuardedRange, MemoryKind, MemoryRegion, Target};
use crate::{Error, Probe, Result};

const FICR_CODEPAGESIZE: u32 = 0x1000_0010;
const FICR_CODESIZE: u32 = 0x1000_0014;
const FICR_INFO_PART: u32 = 0x1000_0100;
const FICR_INFO_RAM: u32 = 0x1000_010C;

/// Start of the UICR.
pub const UICR: u32 = 0x1000_1000;
const UICR_APPROTECT: u32 = 0x1000_1208;
const UICR_DEBUGCTRL: u32 = 0x1000_1210;
const UICR_REGOUT0: u32 = 0x1000_1304;

const NVMC_READY: u32 = 0x4001_E400;
const NVMC_CONFIG: u32 = 0x4001_E504;
const NVMC_ERASEPAGE: u32 = 0x4001_E508;
const NVMC_ERASEALL: u32 = 0x4001_E50C;
const NVMC_ERASEUICR: u32 = 0x4001_E514;

const WDT_RUNSTATUS: u32 = 0x4001_0400;
const WDT_CRV: u32 = 0x4001_0504;
const WDT_RREN: u32 = 0x4001_0508;
const WDT_RR0: u32 = 0x4001_0600;
/// The value a reload request register takes to count as written.
const WDT_RELOAD: u32 = 0x6E52_4635;
/// Frequency of the clock the watchdog counts.
const WDT_CLOCK_HZ: u64 = 32_768;

const CONFIG_READ: u32 = 0;
const CONFIG_WRITE: u32 = 1;
const CONFIG_ERASE: u32 = 2;

/// Parts and the RAM they have, in KiB, for when `INFO.RAM` is not programmed.
const PARTS: &[(u32, u32)] = &[
    (0x52805, 24),
    (0x52810, 24),
    (0x52811, 24),
    (0x52820, 32),
    (0x52832, 64),
    (0x52833, 128),
    (0x52840, 256),
];

/// Recognises an nRF52 from `FICR.INFO.PART`, or returns `None`.
pub fn identify<P: Probe>(target: &mut Target<P>) -> Result<Option<Identity>> {
    let Some(part) = try_read(target, FICR_INFO_PART)? else {
        return Ok(None);
    };
    let Some(&(_, default_ram)) = PARTS.iter().find(|&&(p, _)| p == part) else {
        return Ok(None);
    };
    let page = try_read(target, FICR_CODEPAGESIZE)?.unwrap_or(0);
    let pages = try_read(target, FICR_CODESIZE)?.unwrap_or(0);
    if page != 4096 || pages == 0 || pages > 1024 {
        return Ok(None);
    }
    let ram_kib = match try_read(target, FICR_INFO_RAM)? {
        Some(kib) if kib > 0 && kib <= 1024 => kib,
        _ => default_ram,
    };
    Ok(Some(describe(part, page * pages, ram_kib)))
}

fn describe(part: u32, flash_size: u32, ram_kib: u32) -> Identity {
    let memory = vec![
        MemoryRegion {
            erase_size: Some(4096),
            ..MemoryRegion::new("FLASH", MemoryKind::Flash, 0, u64::from(flash_size))
        },
        MemoryRegion::new(
            "FICR (factory information)",
            MemoryKind::Rom,
            0x1000_0000,
            0x1000,
        ),
        MemoryRegion {
            erase_size: Some(0x1000),
            ..MemoryRegion::new(
                "UICR (user information)",
                MemoryKind::Flash,
                u64::from(UICR),
                0x1000,
            )
        },
        MemoryRegion::new(
            "RAM",
            MemoryKind::Ram,
            0x2000_0000,
            u64::from(ram_kib) * 1024,
        ),
        MemoryRegion::new(
            "Peripherals",
            MemoryKind::Peripheral,
            0x4000_0000,
            0x2000_0000,
        ),
        MemoryRegion::new(
            "Cortex-M system",
            MemoryKind::Peripheral,
            0xE000_0000,
            0x2000_0000,
        ),
    ];
    let mut guarded = vec![
        GuardedRange {
            start: u64::from(UICR_APPROTECT),
            size: 4,
            what: "UICR.APPROTECT, access port protection".into(),
            consequence: "Enabling it locks out the debugger; only a full chip erase through \
                          the CTRL-AP opens it again, and that wipes all flash and UICR."
                .into(),
        },
        GuardedRange {
            start: u64::from(NVMC_ERASEALL),
            size: 4,
            what: "NVMC.ERASEALL".into(),
            consequence: "Erases all flash and the UICR at once, including boot loaders and \
                          their settings."
                .into(),
        },
        GuardedRange {
            start: u64::from(NVMC_ERASEUICR),
            size: 4,
            what: "NVMC.ERASEUICR".into(),
            consequence: "Erases the UICR, including APPROTECT. On nRF52 revisions with \
                          hardware access port protection, an erased APPROTECT locks out the \
                          debugger from the next reset; only a full chip erase through the \
                          CTRL-AP opens it again, and that wipes all flash and UICR."
                .into(),
        },
    ];
    if matches!(part, 0x52833 | 0x52840) {
        guarded.push(GuardedRange {
            start: u64::from(UICR_DEBUGCTRL),
            size: 4,
            what: "UICR.DEBUGCTRL, CPU debug and trace enables".into(),
            consequence: "Can disable CPU debugging until the UICR is erased.".into(),
        });
        guarded.push(GuardedRange {
            start: u64::from(UICR_REGOUT0),
            size: 4,
            what: "UICR.REGOUT0, the GPIO supply voltage when powered from VDDH".into(),
            consequence: "A higher voltage than the board was designed for can damage parts \
                          connected to the GPIOs."
                .into(),
        });
    }
    Identity {
        name: format!("nRF{part:X}"),
        family: Some("nrf52".into()),
        vendor: Some("Nordic Semiconductor".into()),
        memory,
        guarded,
        flash_algorithms: Vec::new(),
        source: None,
    }
}

/// Erasing a page takes up to 85 ms.
const PAGE_ERASE_TIMEOUT: Duration = Duration::from_millis(500);
/// Writing a word takes up to 41 us, so 4 KiB takes up to 42 ms.
const PROGRAM_TIMEOUT: Duration = Duration::from_millis(500);
/// The shortest watchdog timeout the driver can keep reloaded: between two reloads come
/// at most one page erase (up to 85 ms) or one program call (up to 42 ms), plus the
/// debug link's latency.
const WATCHDOG_MIN_TIMEOUT: Duration = Duration::from_millis(200);

/// The nRF52 flash driver. See the [module docs](self).
#[derive(Debug)]
pub struct Nrf52Flash {
    workspace: Workspace,
    /// Code flash size in bytes.
    size: u32,
    /// When the watchdog is running: the reload request registers (`RREN`) that must all
    /// be written to reload it.
    watchdog: Option<u32>,
}

impl Nrf52Flash {
    /// A driver for `size` bytes of code flash, using RAM at `workspace`.
    pub fn new(workspace: Workspace, size: u32) -> Self {
        Self {
            workspace,
            size,
            watchdog: None,
        }
    }

    /// Finds out whether the watchdog is running and, if so, whether it can be kept
    /// reloaded; reloads it if it is.
    fn check_watchdog(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        self.watchdog = None;
        if mem.read_u32(u64::from(WDT_RUNSTATUS))? & 1 == 0 {
            return Ok(());
        }
        let crv = mem.read_u32(u64::from(WDT_CRV))?;
        let requests = mem.read_u32(u64::from(WDT_RREN))? & 0xFF;
        // It times out after CRV + 1 cycles of its 32.768 kHz clock.
        let timeout = Duration::from_micros((u64::from(crv) + 1) * 1_000_000 / WDT_CLOCK_HZ);
        let stuck = "Once started, it keeps running through the soft reset before flashing; \
                     power-cycle the board and attach under reset (connect: reset_halt), so \
                     that the firmware cannot start it, then flash again";
        if requests == 0 {
            return Err(Error::Flash(format!(
                "the nRF52's watchdog is running with no reload request register enabled, so \
                 it cannot be kept from resetting the chip part way through flashing. {stuck}"
            )));
        }
        if timeout < WATCHDOG_MIN_TIMEOUT {
            return Err(Error::Flash(format!(
                "the nRF52's watchdog is running with a timeout of {} ms, too short to keep \
                 it reloaded while flash is erased and programmed (at least {} ms is \
                 needed). {stuck}",
                timeout.as_millis(),
                WATCHDOG_MIN_TIMEOUT.as_millis()
            )));
        }
        self.watchdog = Some(requests);
        self.reload_watchdog(mem)
    }

    /// Reloads the watchdog, if it is running, by writing every enabled reload request
    /// register.
    fn reload_watchdog(&self, mem: &mut dyn MemoryAccess) -> Result<()> {
        let Some(requests) = self.watchdog else {
            return Ok(());
        };
        for n in (0..8).filter(|n| requests & (1 << n) != 0) {
            mem.write_u32(u64::from(WDT_RR0 + 4 * n), WDT_RELOAD)?;
        }
        Ok(())
    }

    fn wait_ready(&self, mem: &mut dyn MemoryAccess, what: &str) -> Result<()> {
        flash::poll(mem, NVMC_READY, PAGE_ERASE_TIMEOUT, what, |r| r & 1 != 0).map(drop)
    }

    fn config(&self, mem: &mut dyn MemoryAccess, mode: u32) -> Result<()> {
        mem.write_u32(u64::from(NVMC_CONFIG), mode)
    }

    fn erase_page(&self, mem: &mut dyn MemoryAccess, page: u32) -> Result<()> {
        if page == UICR {
            return self.erase_uicr(mem);
        }
        if page < self.size {
            self.reload_watchdog(mem)?;
            mem.write_u32(u64::from(NVMC_ERASEPAGE), page)?;
        } else {
            return Err(Error::Flash(format!(
                "{page:#010x} is not an nRF52 flash page"
            )));
        }
        self.wait_ready(mem, &format!("erase of the page at {page:#010x}"))
    }

    /// Erases the UICR and writes `APPROTECT` back at once, before anything else. An
    /// erased `APPROTECT` protects the access port on nRF52 revisions with hardware
    /// protection, so if the connection were lost between the erase and the rewrite of
    /// the rest of the UICR, the next reset would lock the chip; this shrinks that window
    /// to one word write. The caller writes the rest of the UICR, `APPROTECT` included,
    /// afterwards; the second write of the same value is within the two writes a word
    /// allows between erases. Called, and returns, in erase mode.
    fn erase_uicr(&self, mem: &mut dyn MemoryAccess) -> Result<()> {
        let approtect = mem.read_u32(u64::from(UICR_APPROTECT))?;
        self.reload_watchdog(mem)?;
        mem.write_u32(u64::from(NVMC_ERASEUICR), 1)?;
        self.wait_ready(mem, "erase of the UICR")?;
        if approtect == u32::MAX {
            return Ok(());
        }
        self.config(mem, CONFIG_WRITE)?;
        let written = mem
            .write_u32(u64::from(UICR_APPROTECT), approtect)
            .and_then(|()| self.wait_ready(mem, "the write of UICR.APPROTECT"));
        self.config(mem, CONFIG_ERASE)?;
        written
    }
}

impl FlashDriver for Nrf52Flash {
    fn write_unit(&self) -> u32 {
        4
    }

    fn max_program_len(&self) -> u32 {
        self.workspace.buffer_len
    }

    fn begin(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        flash::halt(mem)?;
        self.check_watchdog(mem)?;
        self.wait_ready(mem, "the NVMC to be ready")?;
        mem.write_block_u32(u64::from(self.workspace.code), &stub::CODE)
    }

    fn erase(&mut self, mem: &mut dyn MemoryAccess, address: u32, len: u32) -> Result<()> {
        self.config(mem, CONFIG_ERASE)?;
        let result = (address..address + len)
            .step_by(4096)
            .try_for_each(|page| self.erase_page(mem, page));
        self.config(mem, CONFIG_READ)?;
        result
    }

    /// Erases every code flash page, one by one. `ERASEALL` would be faster, but it also
    /// erases the UICR, which holds the access port protection setting and boot loader
    /// settings.
    fn erase_all(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        self.erase(mem, 0, self.size)
    }

    fn program(&mut self, mem: &mut dyn MemoryAccess, address: u32, data: &[u8]) -> Result<()> {
        let ws = self.workspace;
        mem.write_bytes(u64::from(ws.buffer), data)?;
        self.config(mem, CONFIG_WRITE)?;
        self.reload_watchdog(mem)?;
        let called = flash::call_function(
            mem,
            ws.code + stub::COPY_WAIT_SET,
            [address, ws.buffer, data.len() as u32, NVMC_READY],
            ws.stack_top,
            ws.code,
            PROGRAM_TIMEOUT,
        );
        self.config(mem, CONFIG_READ)?;
        called.map(drop)
    }

    fn end(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        self.config(mem, CONFIG_READ)
    }

    fn keep_alive(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        self.reload_watchdog(mem)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_guards_follow_the_part() {
        let id = describe(0x52840, 1024 * 1024, 256);
        assert_eq!(id.name, "nRF52840");
        assert_eq!(id.guarded.len(), 5);
        assert!(
            id.guarded
                .iter()
                .any(|g| g.start == u64::from(NVMC_ERASEUICR))
        );
        let id = describe(0x52832, 512 * 1024, 64);
        assert_eq!(id.name, "nRF52832");
        assert!(
            id.guarded
                .iter()
                .all(|g| g.start != u64::from(UICR_REGOUT0))
        );
    }
}
