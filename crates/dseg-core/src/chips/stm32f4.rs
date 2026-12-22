//! STM32F4: identification, memory map, guarded ranges and the flash driver.
//!
//! Register addresses and bit positions follow the STM32F4 reference manuals (RM0090,
//! RM0368, RM0383, RM0390, RM0401, RM0402, RM0430): `DBGMCU_IDCODE` at `0xE004_2000`,
//! the flash size in KiB at `0x1FFF_7A22`, and the FLASH interface at `0x4002_3C00`.
//!
//! Main flash has sectors of 16, 16, 16, 16, 64 and then 128 KiB. Parts with 2 MiB have two
//! banks of 1 MiB with that layout each; sectors 12 to 23 (bank 2) are encoded in
//! `FLASH_CR.SNB` as `0b1_0000` plus the sector's index within the bank. The 1 MiB
//! STM32F42x/43x and STM32F469/479 can be set to two banks of 512 KiB by the `DB1M` option
//! bit, with the same layout and encoding per bank (sectors 0-7 and 12-19).
//!
//! The driver programs with 32-bit parallelism (`PSIZE` = x32), which needs a supply of
//! 2.7 to 3.6 V; at lower voltages programming fails with `PGPERR`.

use std::time::Duration;

use super::{Identity, try_read};
use crate::flash::{self, FlashDriver, Workspace, stub};
use crate::memory::MemoryAccess;
use crate::target::{GuardedRange, MemoryKind, MemoryRegion, Target};
use crate::{Error, Probe, Result};

/// `DBGMCU_IDCODE`: revision in bits 31:16, device ID in bits 11:0.
pub const DBGMCU_IDCODE: u32 = 0xE004_2000;
/// Flash size in KiB (a halfword at `0x1FFF_7A22`, read as the upper half of this word).
const FLASH_SIZE_WORD: u32 = 0x1FFF_7A20;

/// Start of main flash.
pub const FLASH_BASE: u32 = 0x0800_0000;

const FLASH_ACR: u32 = 0x4002_3C00;
const FLASH_KEYR: u32 = 0x4002_3C04;
const FLASH_OPTKEYR: u32 = 0x4002_3C08;
const FLASH_SR: u32 = 0x4002_3C0C;
const FLASH_CR: u32 = 0x4002_3C10;
const FLASH_OPTCR: u32 = 0x4002_3C14;

/// `DBGMCU_APB1_FZ`: peripherals that stop while the core is halted.
const DBGMCU_APB1_FZ: u32 = 0xE004_2008;
const DBG_WWDG_STOP: u32 = 1 << 11;
const DBG_IWDG_STOP: u32 = 1 << 12;
/// `IWDG_KR`: writing `IWDG_RELOAD` restarts the independent watchdog's countdown. It
/// does nothing to a watchdog that is not running.
const IWDG_KR: u32 = 0x4000_3000;
const IWDG_RELOAD: u32 = 0xAAAA;

const KEY1: u32 = 0x4567_0123;
const KEY2: u32 = 0xCDEF_89AB;

const ACR_ICEN: u32 = 1 << 9;
const ACR_DCEN: u32 = 1 << 10;
const ACR_ICRST: u32 = 1 << 11;
const ACR_DCRST: u32 = 1 << 12;

const SR_OPERR: u32 = 1 << 1;
const SR_WRPERR: u32 = 1 << 4;
const SR_PGAERR: u32 = 1 << 5;
const SR_PGPERR: u32 = 1 << 6;
const SR_PGSERR: u32 = 1 << 7;
const SR_BSY: u32 = 1 << 16;
/// Every error flag, plus `EOP`; all are cleared by writing ones.
const SR_CLEAR: u32 = 0xF3;
const SR_ERRORS: u32 = SR_OPERR | SR_WRPERR | SR_PGAERR | SR_PGPERR | SR_PGSERR;

const CR_PG: u32 = 1 << 0;
const CR_SER: u32 = 1 << 1;
const CR_MER: u32 = 1 << 2;
const CR_PSIZE_X32: u32 = 0b10 << 8;
const CR_MER1: u32 = 1 << 15;
const CR_STRT: u32 = 1 << 16;
const CR_LOCK: u32 = 1 << 31;

/// `FLASH_OPTCR.DB1M`: a 1 MiB part is organised as two banks of 512 KiB.
const OPTCR_DB1M: u32 = 1 << 30;
/// Parts that have the `DB1M` option: STM32F42x/43x and STM32F469/479.
const DB1M_PARTS: [u16; 2] = [0x419, 0x434];

/// One STM32F4 line.
struct Part {
    dev_id: u16,
    name: &'static str,
    /// Contiguous SRAM at `0x2000_0000`, in KiB.
    sram_kib: u32,
    /// Whether the part has 64 KiB of core-coupled RAM at `0x1000_0000`.
    ccm: bool,
    /// Flash size to assume when the size register cannot be read, in KiB.
    max_flash_kib: u32,
}

const PARTS: &[Part] = &[
    Part {
        dev_id: 0x413,
        name: "STM32F405/407/415/417",
        sram_kib: 128,
        ccm: true,
        max_flash_kib: 1024,
    },
    Part {
        dev_id: 0x419,
        name: "STM32F427/429/437/439",
        sram_kib: 192,
        ccm: true,
        max_flash_kib: 2048,
    },
    Part {
        dev_id: 0x434,
        name: "STM32F469/479",
        sram_kib: 320,
        ccm: true,
        max_flash_kib: 2048,
    },
    Part {
        dev_id: 0x423,
        name: "STM32F401xB/C",
        sram_kib: 64,
        ccm: false,
        max_flash_kib: 256,
    },
    Part {
        dev_id: 0x433,
        name: "STM32F401xD/E",
        sram_kib: 96,
        ccm: false,
        max_flash_kib: 512,
    },
    Part {
        dev_id: 0x431,
        name: "STM32F411xC/E",
        sram_kib: 128,
        ccm: false,
        max_flash_kib: 512,
    },
    Part {
        dev_id: 0x421,
        name: "STM32F446",
        sram_kib: 128,
        ccm: false,
        max_flash_kib: 512,
    },
    Part {
        dev_id: 0x441,
        name: "STM32F412",
        sram_kib: 256,
        ccm: false,
        max_flash_kib: 1024,
    },
    Part {
        dev_id: 0x458,
        name: "STM32F410",
        sram_kib: 32,
        ccm: false,
        max_flash_kib: 128,
    },
    Part {
        dev_id: 0x463,
        name: "STM32F413/423",
        sram_kib: 320,
        ccm: false,
        max_flash_kib: 1536,
    },
];

/// Recognises an STM32F4 from `DBGMCU_IDCODE`, or returns `None`.
pub fn identify<P: Probe>(target: &mut Target<P>) -> Result<Option<Identity>> {
    let Some(idcode) = try_read(target, DBGMCU_IDCODE)? else {
        return Ok(None);
    };
    let dev_id = (idcode & 0xFFF) as u16;
    let Some(part) = PARTS.iter().find(|p| p.dev_id == dev_id) else {
        return Ok(None);
    };
    let reported = try_read(target, FLASH_SIZE_WORD)?.map(|w| w >> 16);
    let flash_kib = match reported {
        Some(kib) if kib > 0 && kib <= part.max_flash_kib => kib,
        _ => part.max_flash_kib,
    };
    let db1m = flash_kib == 1024
        && DB1M_PARTS.contains(&dev_id)
        && try_read(target, FLASH_OPTCR)?.is_some_and(|optcr| optcr & OPTCR_DB1M != 0);
    Ok(Some(describe(part, flash_kib, db1m)))
}

/// The chip's identity. `db1m` says a 1 MiB part is set to two banks by `FLASH_OPTCR.DB1M`.
fn describe(part: &Part, flash_kib: u32, db1m: bool) -> Identity {
    let flash_size = flash_kib * 1024;
    let dual_bank = flash_size > 1536 * 1024 || db1m;
    let mut memory = Vec::new();
    if dual_bank {
        let bank = flash_size / 2;
        memory.extend(bank_regions("FLASH bank 1", FLASH_BASE, bank, 0));
        memory.extend(bank_regions("FLASH bank 2", FLASH_BASE + bank, bank, 12));
    } else {
        memory.extend(bank_regions("FLASH", FLASH_BASE, flash_size, 0));
    }
    memory.push(MemoryRegion::new(
        "SRAM",
        MemoryKind::Ram,
        0x2000_0000,
        u64::from(part.sram_kib) * 1024,
    ));
    if part.ccm {
        memory.push(MemoryRegion::new(
            "CCM RAM (data only)",
            MemoryKind::Ram,
            0x1000_0000,
            64 * 1024,
        ));
    }
    memory.extend([
        MemoryRegion::new(
            "System memory (ST boot loader)",
            MemoryKind::Rom,
            0x1FFF_0000,
            0x7800,
        ),
        MemoryRegion::new("OTP", MemoryKind::Flash, 0x1FFF_7800, 0x210),
        MemoryRegion::new("Option bytes", MemoryKind::Flash, 0x1FFF_C000, 16),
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
    ]);

    let mut guarded = vec![
        GuardedRange {
            start: 0x1FFF_C000,
            size: 16,
            what: "STM32F4 option bytes (read-out protection, write protection, reset and \
                   watchdog options)"
                .into(),
            consequence: "Read-out protection level 2 disables the debug port permanently; \
                          level 1 blocks debug access to flash until a mass erase wipes it."
                .into(),
        },
        GuardedRange {
            start: u64::from(FLASH_OPTKEYR),
            size: 4,
            what: "FLASH_OPTKEYR, the option byte unlock key register".into(),
            consequence: "Unlocks option byte programming, the path to permanent read-out \
                          protection."
                .into(),
        },
        GuardedRange {
            start: u64::from(FLASH_OPTCR),
            size: if dual_bank { 8 } else { 4 },
            what: if dual_bank {
                "FLASH_OPTCR and FLASH_OPTCR1, the option control registers".into()
            } else {
                "FLASH_OPTCR, the option control register".into()
            },
            consequence: "Starting an option byte program can set read-out protection level \
                          2, which disables debugging permanently."
                .into(),
        },
        GuardedRange {
            start: 0x1FFF_7800,
            size: 0x210,
            what: "STM32F4 one-time-programmable area and its lock bytes".into(),
            consequence: "OTP bits can never be erased, and a locked block can never be \
                          written again."
                .into(),
        },
    ];
    if dual_bank {
        guarded.push(GuardedRange {
            start: 0x1FFE_C000,
            size: 16,
            what: "STM32F4 bank 2 option bytes (write protection)".into(),
            consequence: "Part of the option bytes; written together with read-out \
                          protection."
                .into(),
        });
        memory.push(MemoryRegion::new(
            "Option bytes (bank 2)",
            MemoryKind::Flash,
            0x1FFE_C000,
            16,
        ));
    }
    Identity {
        name: part.name.into(),
        family: Some("stm32f4".into()),
        vendor: Some("STMicroelectronics".into()),
        memory,
        guarded,
        flash_algorithms: Vec::new(),
        source: None,
    }
}

/// The regions of one bank of `size` bytes at `start`, whose first sector is
/// `first_sector`: up to four 16 KiB sectors, one of 64 KiB, then 128 KiB sectors.
fn bank_regions(name: &str, start: u32, size: u32, first_sector: u32) -> Vec<MemoryRegion> {
    let mut regions = Vec::new();
    let mut add = |offset: u32, len: u32, erase: u32| {
        if offset >= size {
            return;
        }
        let len = len.min(size - offset);
        let first = first_sector + sector_in_bank(offset);
        let last = first_sector + sector_in_bank(offset + len - 1);
        let sectors = if first == last {
            format!("sector {first}")
        } else {
            format!("sectors {first}-{last}")
        };
        regions.push(MemoryRegion {
            erase_size: Some(erase),
            ..MemoryRegion::new(
                &format!("{name} {sectors}"),
                MemoryKind::Flash,
                u64::from(start + offset),
                u64::from(len),
            )
        });
    };
    add(0, 0x1_0000, 0x4000);
    add(0x1_0000, 0x1_0000, 0x1_0000);
    add(0x2_0000, size.saturating_sub(0x2_0000), 0x2_0000);
    regions
}

/// Index of the sector holding `offset` within a bank.
fn sector_in_bank(offset: u32) -> u32 {
    match offset {
        0..0x1_0000 => offset / 0x4000,
        0x1_0000..0x2_0000 => 4,
        _ => 5 + (offset - 0x2_0000) / 0x2_0000,
    }
}

/// The STM32F4 flash driver. See the [module docs](self).
#[derive(Debug)]
pub struct Stm32F4Flash {
    workspace: Workspace,
    /// Main flash size in bytes.
    size: u32,
    /// Main flash is two banks of half the size each.
    dual_bank: bool,
}

impl Stm32F4Flash {
    /// A driver for `size` bytes of main flash, using RAM at `workspace`. `dual_bank`
    /// says the flash is two banks of half the size each: always so with 2 MiB, and with
    /// 1 MiB when the `DB1M` option is set.
    pub fn new(workspace: Workspace, size: u32, dual_bank: bool) -> Self {
        Self {
            workspace,
            size,
            dual_bank,
        }
    }

    /// Whether `memory`, a chip's memory map as [`identify`] describes it, has main
    /// flash of `size` bytes in two banks: the second bank starts at half the size with
    /// a 16 KiB sector, where a single bank has a 128 KiB sector.
    pub fn is_dual_bank(memory: &[MemoryRegion], size: u32) -> bool {
        let bank_2 = u64::from(FLASH_BASE + size / 2);
        memory.iter().any(|r| {
            r.kind == MemoryKind::Flash && r.start == bank_2 && r.erase_size == Some(0x4000)
        })
    }

    fn dual_bank(&self) -> bool {
        self.dual_bank
    }

    /// `FLASH_CR.SNB` for the sector at `address`, and the sector's size.
    fn sector(&self, address: u32) -> Result<(u32, u32)> {
        let offset = address
            .checked_sub(FLASH_BASE)
            .filter(|&o| o < self.size)
            .ok_or_else(|| Error::Flash(format!("{address:#010x} is not in main flash")))?;
        let (bank, within) = if self.dual_bank() {
            let bank = self.size / 2;
            (offset / bank, offset % bank)
        } else {
            (0, offset)
        };
        let n = sector_in_bank(within);
        let size = match n {
            0..=3 => 0x4000,
            4 => 0x1_0000,
            _ => 0x2_0000,
        };
        let snb = if bank == 1 { 0x10 | n } else { n };
        Ok((snb, size))
    }

    fn wait_idle(&self, mem: &mut dyn MemoryAccess, timeout: Duration, what: &str) -> Result<()> {
        let sr = flash::poll(mem, FLASH_SR, timeout, what, |sr| sr & SR_BSY == 0)?;
        check_status(sr, what)
    }

    /// Resets the instruction and data caches, so that reads see what is in flash now.
    fn flush_caches(&self, mem: &mut dyn MemoryAccess) -> Result<()> {
        let acr = mem.read_u32(u64::from(FLASH_ACR))?;
        let off = acr & !(ACR_ICEN | ACR_DCEN);
        // The caches can only be reset while they are disabled.
        mem.write_u32(u64::from(FLASH_ACR), off)?;
        mem.write_u32(u64::from(FLASH_ACR), off | ACR_ICRST | ACR_DCRST)?;
        mem.write_u32(u64::from(FLASH_ACR), off)?;
        mem.write_u32(u64::from(FLASH_ACR), acr)
    }
}

/// Turns `FLASH_SR` error flags into an error that says what they mean.
fn check_status(sr: u32, what: &str) -> Result<()> {
    if sr & SR_ERRORS == 0 {
        return Ok(());
    }
    let mut causes = Vec::new();
    if sr & SR_WRPERR != 0 {
        causes.push("WRPERR: the sector is write-protected by the option bytes");
    }
    if sr & SR_PGAERR != 0 {
        causes.push("PGAERR: a write was not aligned to the programming size");
    }
    if sr & SR_PGPERR != 0 {
        causes.push(
            "PGPERR: the programming size does not match the writes \
             (32-bit programming needs a 2.7-3.6 V supply)",
        );
    }
    if sr & SR_PGSERR != 0 {
        causes.push("PGSERR: the controller was not set up for the operation");
    }
    if sr & SR_OPERR != 0 {
        causes.push("OPERR: the operation failed");
    }
    Err(Error::Flash(format!(
        "STM32F4 {what} failed, FLASH_SR = {sr:#010x}: {}",
        causes.join("; ")
    )))
}

/// Erasing a 128 KiB sector takes up to 2 s at x32; allow twice that.
const SECTOR_ERASE_TIMEOUT: Duration = Duration::from_secs(4);
/// A mass erase of 1 MiB takes up to 16 s at x32, and each bank is erased in turn.
const MASS_ERASE_TIMEOUT: Duration = Duration::from_secs(64);
/// Programming 4 KiB takes about 16 ms at x32.
const PROGRAM_TIMEOUT: Duration = Duration::from_secs(1);

impl FlashDriver for Stm32F4Flash {
    fn write_unit(&self) -> u32 {
        4
    }

    fn max_program_len(&self) -> u32 {
        self.workspace.buffer_len
    }

    fn begin(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        flash::halt(mem)?;
        // A watchdog started by the option bytes (hardware watchdog) runs from reset, and
        // one started by firmware runs until the next reset. Stop both while the core is
        // halted, so that the host's work between flash routines does not count; the
        // routines themselves reload the independent watchdog before each run.
        let fz = mem.read_u32(u64::from(DBGMCU_APB1_FZ))?;
        mem.write_u32(
            u64::from(DBGMCU_APB1_FZ),
            fz | DBG_WWDG_STOP | DBG_IWDG_STOP,
        )?;
        self.wait_idle(mem, SECTOR_ERASE_TIMEOUT, "the previous flash operation")
            .or_else(|e| match e {
                // Leftover error flags are cleared below; only a busy controller matters.
                Error::Flash(m) if !m.contains("timed out") => Ok(()),
                other => Err(other),
            })?;
        if mem.read_u32(u64::from(FLASH_CR))? & CR_LOCK != 0 {
            mem.write_u32(u64::from(FLASH_KEYR), KEY1)?;
            mem.write_u32(u64::from(FLASH_KEYR), KEY2)?;
            if mem.read_u32(u64::from(FLASH_CR))? & CR_LOCK != 0 {
                return Err(Error::Flash(
                    "the STM32F4 flash controller stayed locked after the unlock keys; \
                     a wrong key earlier locks it until the next reset"
                        .into(),
                ));
            }
        }
        mem.write_u32(u64::from(FLASH_SR), SR_CLEAR)?;
        mem.write_block_u32(u64::from(self.workspace.code), &stub::CODE)
    }

    fn prepare_read(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        self.flush_caches(mem)
    }

    fn erase(&mut self, mem: &mut dyn MemoryAccess, address: u32, len: u32) -> Result<()> {
        let end = address + len;
        let mut at = address;
        while at < end {
            let (snb, size) = self.sector(at)?;
            let cr = CR_SER | (snb << 3) | CR_PSIZE_X32;
            mem.write_u32(u64::from(FLASH_CR), cr)?;
            mem.write_u32(u64::from(FLASH_CR), cr | CR_STRT)?;
            let what = format!("erase of the sector at {at:#010x}");
            let result = self.wait_idle(mem, SECTOR_ERASE_TIMEOUT, &what);
            mem.write_u32(u64::from(FLASH_CR), 0)?;
            result?;
            at += size;
        }
        Ok(())
    }

    fn erase_all(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        let mer = if self.dual_bank() {
            CR_MER | CR_MER1
        } else {
            CR_MER
        };
        let cr = mer | CR_PSIZE_X32;
        mem.write_u32(u64::from(FLASH_CR), cr)?;
        mem.write_u32(u64::from(FLASH_CR), cr | CR_STRT)?;
        let result = self.wait_idle(mem, MASS_ERASE_TIMEOUT, "mass erase");
        mem.write_u32(u64::from(FLASH_CR), 0)?;
        result
    }

    fn program(&mut self, mem: &mut dyn MemoryAccess, address: u32, data: &[u8]) -> Result<()> {
        let ws = self.workspace;
        mem.write_bytes(u64::from(ws.buffer), data)?;
        mem.write_u32(u64::from(FLASH_CR), CR_PG | CR_PSIZE_X32)?;
        // The core runs while the routine programs, so the watchdog counts: give it its
        // full timeout (at least 512 ms with the reset prescaler) for the 16 ms or so the
        // routine takes.
        mem.write_u32(u64::from(IWDG_KR), IWDG_RELOAD)?;
        let called = flash::call_function(
            mem,
            ws.code + stub::COPY_WAIT_CLEAR16,
            [address, ws.buffer, data.len() as u32, FLASH_SR],
            ws.stack_top,
            ws.code,
            PROGRAM_TIMEOUT,
        );
        let sr = mem.read_u32(u64::from(FLASH_SR));
        mem.write_u32(u64::from(FLASH_CR), 0)?;
        called?;
        check_status(sr?, &format!("programming at {address:#010x}"))
    }

    fn end(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        self.flush_caches(mem)?;
        mem.write_u32(u64::from(FLASH_CR), CR_LOCK)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(dev_id: u16) -> &'static Part {
        PARTS.iter().find(|p| p.dev_id == dev_id).unwrap()
    }

    #[test]
    fn single_bank_layout() {
        let id = describe(part(0x413), 1024, false);
        let flash: Vec<_> = id
            .memory
            .iter()
            .filter(|r| r.erase_size.is_some())
            .map(|r| (r.name.as_str(), r.start, r.size, r.erase_size.unwrap()))
            .collect();
        assert_eq!(
            flash,
            [
                ("FLASH sectors 0-3", 0x0800_0000, 0x1_0000, 0x4000),
                ("FLASH sector 4", 0x0801_0000, 0x1_0000, 0x1_0000),
                ("FLASH sectors 5-11", 0x0802_0000, 0xE_0000, 0x2_0000),
            ]
        );
    }

    #[test]
    fn small_parts_have_no_128k_sectors() {
        let id = describe(part(0x458), 128, false);
        let names: Vec<_> = id
            .memory
            .iter()
            .filter(|r| r.erase_size.is_some())
            .map(|r| r.name.as_str())
            .collect();
        assert_eq!(names, ["FLASH sectors 0-3", "FLASH sector 4"]);
    }

    #[test]
    fn dual_bank_sectors_are_encoded_from_16() {
        let driver = Stm32F4Flash::new(Workspace::at(0x2000_0000), 2048 * 1024, true);
        assert_eq!(driver.sector(0x0800_0000).unwrap(), (0, 0x4000));
        assert_eq!(driver.sector(0x0801_0000).unwrap(), (4, 0x1_0000));
        assert_eq!(driver.sector(0x080E_0000).unwrap(), (11, 0x2_0000));
        assert_eq!(driver.sector(0x0810_0000).unwrap(), (0x10, 0x4000));
        assert_eq!(driver.sector(0x081E_0000).unwrap(), (0x1B, 0x2_0000));
        let id = describe(part(0x419), 2048, false);
        assert!(
            id.memory
                .iter()
                .any(|r| r.name == "FLASH bank 2 sectors 12-15")
        );
        assert!(
            id.memory
                .iter()
                .any(|r| r.name == "FLASH bank 2 sectors 17-23")
        );
    }

    #[test]
    fn db1m_splits_a_1_mib_part_into_two_banks() {
        let single = describe(part(0x419), 1024, false);
        assert!(!Stm32F4Flash::is_dual_bank(&single.memory, 1024 * 1024));
        let id = describe(part(0x419), 1024, true);
        let flash: Vec<_> = id
            .memory
            .iter()
            .filter(|r| r.erase_size.is_some() && r.start < 0x1000_0000)
            .map(|r| (r.name.as_str(), r.start, r.size, r.erase_size.unwrap()))
            .collect();
        assert_eq!(
            flash,
            [
                ("FLASH bank 1 sectors 0-3", 0x0800_0000, 0x1_0000, 0x4000),
                ("FLASH bank 1 sector 4", 0x0801_0000, 0x1_0000, 0x1_0000),
                ("FLASH bank 1 sectors 5-7", 0x0802_0000, 0x6_0000, 0x2_0000),
                ("FLASH bank 2 sectors 12-15", 0x0808_0000, 0x1_0000, 0x4000),
                ("FLASH bank 2 sector 16", 0x0809_0000, 0x1_0000, 0x1_0000),
                (
                    "FLASH bank 2 sectors 17-19",
                    0x080A_0000,
                    0x6_0000,
                    0x2_0000
                ),
            ]
        );
        assert!(Stm32F4Flash::is_dual_bank(&id.memory, 1024 * 1024));
        let driver = Stm32F4Flash::new(Workspace::at(0x2000_0000), 1024 * 1024, true);
        assert_eq!(driver.sector(0x0806_0000).unwrap(), (7, 0x2_0000));
        assert_eq!(driver.sector(0x0808_0000).unwrap(), (0x10, 0x4000));
        // Sector 19 is the bank's eighth: 0b1_0000 + 7.
        assert_eq!(driver.sector(0x080E_0000).unwrap(), (0x17, 0x2_0000));
    }

    #[test]
    fn status_errors_are_explained() {
        let err = check_status(SR_WRPERR | SR_BSY, "erase").unwrap_err();
        assert!(err.to_string().contains("write-protected"), "{err}");
        assert!(check_status(SR_BSY | 1, "erase").is_ok());
    }
}
