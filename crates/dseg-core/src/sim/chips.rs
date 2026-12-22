//! Simulated chips for [`SimTarget`](super::SimTarget).
//!
//! Each model answers the identification registers of its chip and models its flash
//! controller closely enough to catch driver mistakes: locked controllers ignore
//! commands, flash cells only go from 1 to 0 when programmed, erases need the controller
//! in erase mode, and so on. Anything a model does not cover reads as plain RAM.
//!
//! - [`Stm32F4Sim`]: STM32F4 `DBGMCU_IDCODE`, the flash-size register and the FLASH
//!   interface (key unlock, sector and mass erase, 32-bit parallelism programming).
//! - [`Nrf52Sim`]: nRF52 FICR and the NVMC (`CONFIG`, page erase, `ERASEALL`,
//!   `ERASEUICR`), with code flash and UICR, and the watchdog ([`SimWdt`]), which keeps
//!   simulated time by the NVMC's erase and write times.
//! - [`Rp2040Sim`]: RP2040 `CHIP_ID`, a multi-drop debug port, a boot ROM function table
//!   whose flash functions run natively, an external QSPI flash behind XIP, and the
//!   watchdog's and DMA channels' control registers, which a system reset leaves alone.
//! - [`SimChip::Stm32N6`]: the STM32N6 debug port (DPv2 with `TARGETID`) and its access
//!   ports: an APB-AP first, the Cortex-M55 behind access port 1. Memory is plain RAM.

use std::collections::BTreeMap;

/// A simulated chip. See the [module docs](self).
#[derive(Clone, Debug, Default)]
pub enum SimChip {
    /// No chip model: the address space is plain RAM.
    #[default]
    Generic,
    /// An STM32F4.
    Stm32F4(Stm32F4Sim),
    /// An nRF52.
    Nrf52(Nrf52Sim),
    /// An RP2040.
    Rp2040(Rp2040Sim),
    /// An STM32N6 in development boot.
    Stm32N6,
}

/// Debug-port and core identification of a simulated chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CoreConfig {
    pub dpidr: u32,
    pub cpuid: u32,
    pub fp_ctrl: u32,
    pub dwt_ctrl: u32,
    pub mvfr0: u32,
    /// `TARGETSEL` that selects the debug port on a multi-drop bus.
    pub targetsel: Option<u32>,
    /// `TARGETID`, read with `DPBANKSEL` 2; 0 when not modelled.
    pub targetid: u32,
    /// The access port in front of the core and memory.
    pub core_ap: u8,
    /// `IDR` of the core's access port.
    pub core_ap_idr: u32,
    /// `IDR` of other access ports, whose other registers read as zero.
    pub other_aps: &'static [(u8, u32)],
}

/// A Cortex-M4F with FPB revision 1 (six code comparators) and four DWT comparators.
pub(crate) const CORTEX_M4F: CoreConfig = CoreConfig {
    dpidr: super::SIM_DPIDR,
    cpuid: super::SIM_CPUID,
    fp_ctrl: super::SIM_FP_CTRL,
    dwt_ctrl: super::SIM_DWT_CTRL,
    mvfr0: super::SIM_MVFR0,
    targetsel: None,
    targetid: 0,
    core_ap: 0,
    core_ap_idr: super::SIM_AP_IDR,
    other_aps: &[],
};

/// An STM32N6: a Cortex-M55 r1p1 with FPB revision 2 (eight code comparators) and four
/// DWT comparators, behind access port 1 of a DPv2 debug port. Access port 0 is an
/// APB-AP and access port 2 an AXI-AP.
pub(crate) const STM32N6: CoreConfig = CoreConfig {
    dpidr: 0x6BA0_2477,
    cpuid: 0x411F_D221,
    fp_ctrl: 0x1000_0080,
    dwt_ctrl: 0x4000_0000,
    mvfr0: super::SIM_MVFR0,
    targetsel: None,
    targetid: crate::chips::stm32n6::TARGETID,
    core_ap: crate::chips::stm32n6::CORE_AP,
    core_ap_idr: 0x8477_0001,
    other_aps: &[(0, 0x5477_0002), (2, 0x9477_0004)],
};

impl SimChip {
    pub(crate) fn core_config(&self) -> CoreConfig {
        match self {
            SimChip::Rp2040(_) => CoreConfig {
                dpidr: Rp2040Sim::DPIDR,
                // Cortex-M0+ r0p1.
                cpuid: 0x410C_C601,
                // Breakpoint unit with four comparators.
                fp_ctrl: 0x0000_0040,
                // Two watchpoint comparators.
                dwt_ctrl: 0x2000_0000,
                mvfr0: 0,
                targetsel: Some(Rp2040Sim::TARGETSEL_CORE0),
                ..CORTEX_M4F
            },
            SimChip::Stm32N6 => STM32N6,
            _ => CORTEX_M4F,
        }
    }

    /// Value of a modelled register or memory word, or `None` for plain RAM.
    pub(crate) fn read(&mut self, address: u32) -> Option<u32> {
        match self {
            SimChip::Generic | SimChip::Stm32N6 => None,
            SimChip::Stm32F4(chip) => chip.read(address),
            SimChip::Nrf52(chip) => chip.read(address),
            SimChip::Rp2040(chip) => chip.read(address),
        }
    }

    /// Handles a write to a modelled address. Returns `false` for plain RAM.
    pub(crate) fn write(&mut self, address: u32, value: u32) -> bool {
        match self {
            SimChip::Generic | SimChip::Stm32N6 => false,
            SimChip::Stm32F4(chip) => chip.write(address, value),
            SimChip::Nrf52(chip) => chip.write(address, value),
            SimChip::Rp2040(chip) => chip.write(address, value),
        }
    }

    /// Runs the boot ROM function at `pc`, if the chip has one there, and returns its R0.
    pub(crate) fn call(
        &mut self,
        pc: u32,
        args: [u32; 4],
        ram: &BTreeMap<u32, u32>,
    ) -> Option<u32> {
        match self {
            SimChip::Rp2040(chip) => chip.call(pc, args, ram),
            _ => None,
        }
    }

    /// Returns the chip to its power-on state, keeping flash contents.
    pub(crate) fn reset(&mut self) {
        match self {
            SimChip::Generic | SimChip::Stm32N6 => {}
            SimChip::Stm32F4(chip) => chip.reset(),
            SimChip::Nrf52(chip) => chip.reset(),
            SimChip::Rp2040(chip) => chip.reset(),
        }
    }
}

/// Flash cells: erased words read as all ones, and programming can only clear bits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimFlash {
    /// First address.
    pub base: u32,
    /// Size in bytes.
    pub size: u32,
    words: BTreeMap<u32, u32>,
    /// Erase operations as (address, length), in order.
    pub erases: Vec<(u32, u32)>,
    /// Number of words programmed.
    pub words_programmed: u64,
    /// Words programmed as (address, value), in order.
    pub program_log: Vec<(u32, u32)>,
}

impl SimFlash {
    /// Erased flash.
    pub fn new(base: u32, size: u32) -> Self {
        Self {
            base,
            size,
            words: BTreeMap::new(),
            erases: Vec::new(),
            words_programmed: 0,
            program_log: Vec::new(),
        }
    }

    /// Whether `address` lies in the flash.
    pub fn contains(&self, address: u32) -> bool {
        address >= self.base && address - self.base < self.size
    }

    /// The word at `address`.
    pub fn word(&self, address: u32) -> u32 {
        self.words.get(&(address & !3)).copied().unwrap_or(u32::MAX)
    }

    /// The bytes at `address`.
    pub fn bytes(&self, address: u32, len: usize) -> Vec<u8> {
        (0..len as u32)
            .map(|i| {
                let a = address + i;
                (self.word(a) >> (8 * (a % 4))) as u8
            })
            .collect()
    }

    /// Fills flash directly, as a factory programmer would, bypassing the controller.
    /// `address` must be word-aligned; a partial last word is padded with ones.
    pub fn load(&mut self, address: u32, data: &[u8]) {
        for (i, chunk) in data.chunks(4).enumerate() {
            let mut word = [0xFF; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            self.words
                .insert(address + 4 * i as u32, u32::from_le_bytes(word));
        }
    }

    /// Erases `[address, address + len)`.
    pub fn erase(&mut self, address: u32, len: u32) {
        let end = address.saturating_add(len);
        self.words.retain(|&a, _| a < address || a >= end);
        self.erases.push((address, len));
    }

    /// Programs a word: bits that are already zero stay zero.
    pub fn program(&mut self, address: u32, value: u32) {
        let address = address & !3;
        let word = self.word(address) & value;
        if word == u32::MAX {
            self.words.remove(&address);
        } else {
            self.words.insert(address, word);
        }
        self.words_programmed += 1;
        self.program_log.push((address, value));
    }
}

/// A simulated STM32F4. See the [module docs](self).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stm32F4Sim {
    /// `DEV_ID` reported in `DBGMCU_IDCODE`.
    pub dev_id: u16,
    /// Flash size in KiB, reported at `0x1FFF_7A22`.
    pub flash_kib: u16,
    /// Main flash at `0x0800_0000`.
    pub flash: SimFlash,
    /// Writes to `FLASH_OPTKEYR`, `FLASH_OPTCR` or the option bytes, as (address, value).
    pub option_writes: Vec<(u32, u32)>,
    locked: bool,
    key_state: KeyState,
    cr: u32,
    sr: u32,
    acr: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyState {
    Idle,
    FirstKey,
    /// A wrong key was written: the controller stays locked until reset.
    LockedOut,
}

impl Stm32F4Sim {
    const IDCODE: u32 = 0xE004_2000;
    const FLASH_SIZE_WORD: u32 = 0x1FFF_7A20;
    const ACR: u32 = 0x4002_3C00;
    const KEYR: u32 = 0x4002_3C04;
    const OPTKEYR: u32 = 0x4002_3C08;
    const SR: u32 = 0x4002_3C0C;
    const CR: u32 = 0x4002_3C10;
    const OPTCR: u32 = 0x4002_3C14;
    const OPTION_BYTES: u32 = 0x1FFF_C000;

    const KEY1: u32 = 0x4567_0123;
    const KEY2: u32 = 0xCDEF_89AB;

    const CR_PG: u32 = 1 << 0;
    const CR_SER: u32 = 1 << 1;
    const CR_MER: u32 = 1 << 2;
    const CR_MER1: u32 = 1 << 15;
    const CR_STRT: u32 = 1 << 16;
    const CR_LOCK: u32 = 1 << 31;
    const SR_PGPERR: u32 = 1 << 6;
    const SR_PGSERR: u32 = 1 << 7;
    const SR_ERRORS: u32 = 0xF3;

    /// An STM32F407 with 1 MiB of flash.
    pub fn stm32f407() -> Self {
        Self::new(0x413, 1024)
    }

    /// A chip with `dev_id` and `flash_kib` KiB of flash.
    pub fn new(dev_id: u16, flash_kib: u16) -> Self {
        Self {
            dev_id,
            flash_kib,
            flash: SimFlash::new(0x0800_0000, u32::from(flash_kib) * 1024),
            option_writes: Vec::new(),
            locked: true,
            key_state: KeyState::Idle,
            cr: Self::CR_LOCK,
            sr: 0,
            acr: 0,
        }
    }

    /// Whether the flash controller is locked.
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// Start and length of sector `snb` (the `FLASH_CR.SNB` encoding), if it exists.
    fn sector(&self, snb: u32) -> Option<(u32, u32)> {
        let (bank, n) = if snb & 0x10 != 0 {
            (0x10_0000, snb & 0xF)
        } else {
            (0, snb)
        };
        let (offset, len) = match n {
            0..=3 => (n * 0x4000, 0x4000),
            4 => (0x1_0000, 0x1_0000),
            5..=11 => (0x2_0000 + (n - 5) * 0x2_0000, 0x2_0000),
            _ => return None,
        };
        let offset = bank + offset;
        (offset < self.flash.size).then_some((self.flash.base + offset, len))
    }

    fn read(&mut self, address: u32) -> Option<u32> {
        match address {
            Self::IDCODE => Some(0x1007_0000 | u32::from(self.dev_id)),
            Self::FLASH_SIZE_WORD => Some((u32::from(self.flash_kib) << 16) | 0xFFFF),
            Self::ACR => Some(self.acr),
            Self::KEYR | Self::OPTKEYR => Some(0),
            Self::SR => Some(self.sr),
            Self::CR => Some(self.cr | if self.locked { Self::CR_LOCK } else { 0 }),
            Self::OPTCR => Some(0x0FFF_AAED),
            a if self.flash.contains(a) => Some(self.flash.word(a)),
            _ => None,
        }
    }

    fn write(&mut self, address: u32, value: u32) -> bool {
        match address {
            Self::ACR => self.acr = value,
            Self::KEYR => {
                self.key_state = match (self.key_state, value) {
                    (KeyState::LockedOut, _) => KeyState::LockedOut,
                    (KeyState::Idle, Self::KEY1) => KeyState::FirstKey,
                    (KeyState::FirstKey, Self::KEY2) => {
                        self.locked = false;
                        self.cr &= !Self::CR_LOCK;
                        KeyState::Idle
                    }
                    _ => KeyState::LockedOut,
                };
            }
            Self::SR => self.sr &= !(value & Self::SR_ERRORS),
            Self::CR => self.write_cr(value),
            Self::OPTKEYR | Self::OPTCR => self.option_writes.push((address, value)),
            a if (Self::OPTION_BYTES..Self::OPTION_BYTES + 16).contains(&a) => {
                self.option_writes.push((address, value));
            }
            a if self.flash.contains(a) => {
                if self.locked || self.cr & Self::CR_PG == 0 {
                    self.sr |= Self::SR_PGSERR;
                } else if (self.cr >> 8) & 0x3 != 0b10 {
                    // Word writes need 32-bit parallelism.
                    self.sr |= Self::SR_PGPERR;
                } else {
                    self.flash.program(a, value);
                }
            }
            _ => return false,
        }
        true
    }

    fn write_cr(&mut self, value: u32) {
        if self.locked {
            return;
        }
        if value & Self::CR_LOCK != 0 {
            self.locked = true;
        }
        self.cr = value & !Self::CR_STRT;
        if value & Self::CR_STRT == 0 {
            return;
        }
        if value & (Self::CR_MER | Self::CR_MER1) != 0 {
            self.flash.erase(self.flash.base, self.flash.size);
        } else if value & Self::CR_SER != 0 {
            match self.sector((value >> 3) & 0x1F) {
                Some((start, len)) => self.flash.erase(start, len),
                None => self.sr |= Self::SR_PGSERR,
            }
        }
    }

    fn reset(&mut self) {
        self.locked = true;
        self.key_state = KeyState::Idle;
        self.cr = Self::CR_LOCK;
        self.sr = 0;
    }
}

/// A simulated nRF52. See the [module docs](self).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nrf52Sim {
    /// `FICR.INFO.PART`, such as `0x52840`.
    pub part: u32,
    /// RAM size in KiB, reported in `FICR.INFO.RAM`.
    pub ram_kib: u32,
    /// Code flash at 0.
    pub flash: SimFlash,
    /// UICR at `0x1000_1000`.
    pub uicr: SimFlash,
    /// Writes to flash or UICR that the NVMC ignored because writing was not enabled.
    pub ignored_writes: u32,
    /// The watchdog.
    pub wdt: SimWdt,
    config: u32,
}

/// The nRF52 watchdog, as far as flashing needs it: started by the firmware, reloaded
/// through its reload request registers, and counting simulated time, which only NVMC
/// operations take: 85 ms for a page or UICR erase, made by the debugger with the CPU
/// halted, and 41 us for a word write, made by the flash copy routine with the CPU
/// running. A soft reset does not stop it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SimWdt {
    /// `RUNSTATUS`.
    pub running: bool,
    /// `CRV`: it times out after `CRV + 1` cycles of a 32.768 kHz clock.
    pub crv: u32,
    /// `RREN`: the reload request registers that must all be written to reload it.
    pub rren: u32,
    /// `CONFIG`: bit 3 (`HALT`) set keeps it counting while the CPU is halted.
    pub config: u32,
    /// Reloads.
    pub reloads: u32,
    /// Times it ran out, each of which would have reset the chip.
    pub timeouts: u32,
    elapsed_us: u64,
    requested: u32,
}

impl SimWdt {
    const RUNSTATUS: u32 = 0x4001_0400;
    const CRV: u32 = 0x4001_0504;
    const RREN: u32 = 0x4001_0508;
    const CONFIG: u32 = 0x4001_050C;
    const RR0: u32 = 0x4001_0600;
    const RELOAD: u32 = 0x6E52_4635;

    /// Starts it, as firmware would.
    pub fn start(&mut self, crv: u32, rren: u32, config: u32) {
        *self = Self {
            running: true,
            crv,
            rren,
            config,
            ..Self::default()
        };
    }

    fn read(&self, address: u32) -> Option<u32> {
        match address {
            Self::RUNSTATUS => Some(u32::from(self.running)),
            Self::CRV => Some(self.crv),
            Self::RREN => Some(self.rren),
            Self::CONFIG => Some(self.config),
            _ => None,
        }
    }

    fn write(&mut self, address: u32, value: u32) -> bool {
        if !(Self::RR0..Self::RR0 + 32).contains(&address) {
            return false;
        }
        if self.running && value == Self::RELOAD {
            self.requested |= 1 << ((address - Self::RR0) / 4);
            if self.requested & self.rren == self.rren {
                self.requested = 0;
                self.elapsed_us = 0;
                self.reloads += 1;
            }
        }
        true
    }

    /// Lets `us` microseconds pass, which count while the CPU runs, and while it is
    /// halted if `CONFIG.HALT` says so.
    fn pass(&mut self, us: u64, cpu_halted: bool) {
        if !self.running || (cpu_halted && self.config & (1 << 3) == 0) {
            return;
        }
        self.elapsed_us += us;
        let timeout_us = (u64::from(self.crv) + 1) * 1_000_000 / 32_768;
        if self.elapsed_us >= timeout_us {
            self.timeouts += 1;
            self.elapsed_us = 0;
        }
    }
}

impl Nrf52Sim {
    const PAGE: u32 = 4096;
    const READY: u32 = 0x4001_E400;
    const READYNEXT: u32 = 0x4001_E408;
    const CONFIG: u32 = 0x4001_E504;
    const ERASEPAGE: u32 = 0x4001_E508;
    const ERASEALL: u32 = 0x4001_E50C;
    const ERASEUICR: u32 = 0x4001_E514;

    /// An nRF52840: 1 MiB of flash, 256 KiB of RAM.
    pub fn nrf52840() -> Self {
        Self::new(0x52840, 1024, 256)
    }

    /// An nRF52832: 512 KiB of flash, 64 KiB of RAM.
    pub fn nrf52832() -> Self {
        Self::new(0x52832, 512, 64)
    }

    /// A chip with part number `part` and the given flash and RAM sizes in KiB.
    pub fn new(part: u32, flash_kib: u32, ram_kib: u32) -> Self {
        Self {
            part,
            ram_kib,
            flash: SimFlash::new(0, flash_kib * 1024),
            uicr: SimFlash::new(0x1000_1000, 0x1000),
            ignored_writes: 0,
            wdt: SimWdt::default(),
            config: 0,
        }
    }

    fn read(&mut self, address: u32) -> Option<u32> {
        let ficr = |offset: u32| match offset {
            0x010 => Some(Self::PAGE),
            0x014 => Some(self.flash.size / Self::PAGE),
            0x100 => Some(self.part),
            // "AAD0", stored as ASCII with the first letter in the top byte.
            0x104 => Some(0x4141_4430),
            0x10C => Some(self.ram_kib),
            0x110 => Some(self.flash.size / 1024),
            _ => None,
        };
        match address {
            0x1000_0000..=0x1000_0FFF => Some(ficr(address - 0x1000_0000).unwrap_or(u32::MAX)),
            Self::READY | Self::READYNEXT => Some(1),
            Self::CONFIG => Some(self.config),
            a if self.flash.contains(a) => Some(self.flash.word(a)),
            a if self.uicr.contains(a) => Some(self.uicr.word(a)),
            a => self.wdt.read(a),
        }
    }

    fn write(&mut self, address: u32, value: u32) -> bool {
        let erase_enabled = self.config == 2;
        match address {
            Self::CONFIG => self.config = value & 0x3,
            Self::ERASEPAGE if erase_enabled => {
                if self.flash.contains(value) && value.is_multiple_of(Self::PAGE) {
                    self.flash.erase(value, Self::PAGE);
                    self.wdt.pass(85_000, true);
                }
            }
            Self::ERASEALL if erase_enabled && value & 1 != 0 => {
                self.flash.erase(self.flash.base, self.flash.size);
                self.uicr.erase(self.uicr.base, self.uicr.size);
            }
            Self::ERASEUICR if erase_enabled && value & 1 != 0 => {
                self.uicr.erase(self.uicr.base, self.uicr.size);
                self.wdt.pass(85_000, true);
            }
            Self::ERASEPAGE | Self::ERASEALL | Self::ERASEUICR => {}
            a if self.flash.contains(a) || self.uicr.contains(a) => {
                if self.config != 1 {
                    self.ignored_writes += 1;
                } else if self.flash.contains(a) {
                    self.flash.program(a, value);
                    self.wdt.pass(41, false);
                } else {
                    self.uicr.program(a, value);
                    self.wdt.pass(41, false);
                }
            }
            a => return self.wdt.write(a, value),
        }
        true
    }

    fn reset(&mut self) {
        self.config = 0;
    }
}

/// State of the RP2040's flash interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XipState {
    /// Execute-in-place, as set up by the second-stage boot loader.
    Xip,
    /// Serial commands: XIP reads do not work.
    Commands,
    /// Execute-in-place with plain read commands, after `flash_enter_cmd_xip`.
    CommandXip,
}

/// A simulated RP2040. See the [module docs](self).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rp2040Sim {
    /// The external QSPI flash, at `0x1000_0000`.
    pub flash: SimFlash,
    /// State of the flash interface.
    pub xip: XipState,
    /// Boot ROM functions called, by their two-letter codes.
    pub rom_calls: Vec<String>,
    /// Calls the real boot ROM would not have carried out, or reads that would have
    /// returned garbage, described in words. A correct driver leaves this empty.
    pub misuse: Vec<String>,
    /// The watchdog's `CTRL`: bit 30 (`ENABLE`) set means it is counting.
    pub watchdog_ctrl: u32,
    /// Each DMA channel's `CTRL`: bit 0 (`EN`) set means it may transfer, bit 24 (`BUSY`)
    /// that a transfer is under way.
    pub dma_ctrl: [u32; 12],
    connected: bool,
}

impl Rp2040Sim {
    /// `DPIDR` of the RP2040 debug ports.
    pub const DPIDR: u32 = 0x0BC1_2477;
    /// `TARGETSEL` of core 0's debug port.
    pub const TARGETSEL_CORE0: u32 = 0x0100_2927;

    const CHIP_ID: u32 = 0x4000_0000;
    const XIP_BASE: u32 = 0x1000_0000;
    /// Where the simulated ROM keeps its function table.
    const TABLE: u32 = 0x0100;
    /// The simulated ROM's functions: code and (Thumb) address.
    const FUNCTIONS: [(&'static str, u32); 6] = [
        ("IF", 0x0201),
        ("EX", 0x0211),
        ("RE", 0x0221),
        ("RP", 0x0231),
        ("FC", 0x0241),
        ("CX", 0x0251),
    ];

    /// An RP2040 with 2 MiB of flash, as on a Raspberry Pi Pico.
    pub fn new() -> Self {
        Self::with_flash(2 * 1024 * 1024)
    }

    /// An RP2040 with `size` bytes of flash.
    pub fn with_flash(size: u32) -> Self {
        Self {
            flash: SimFlash::new(Self::XIP_BASE, size),
            xip: XipState::Xip,
            rom_calls: Vec::new(),
            misuse: Vec::new(),
            watchdog_ctrl: 0,
            dma_ctrl: [0; 12],
            connected: false,
        }
    }

    const WATCHDOG_CTRL: u32 = 0x4005_8000;
    const DMA_BASE: u32 = 0x5000_0000;
    const DMA_CHAN_ABORT: u32 = 0x5000_0444;
    const DMA_EN: u32 = 1;
    const DMA_BUSY: u32 = 1 << 24;

    /// The DMA channel whose control register (`CTRL_TRIG` or one of its aliases
    /// `AL1_CTRL`, `AL2_CTRL`, `AL3_CTRL`) is at `address`.
    fn dma_ctrl_channel(address: u32) -> Option<usize> {
        let offset = address.checked_sub(Self::DMA_BASE)?;
        let channel = (offset / 0x40) as usize;
        (channel < 12 && matches!(offset % 0x40, 0x0C | 0x10 | 0x20 | 0x30)).then_some(channel)
    }

    /// Records what would go wrong if a boot ROM flash function ran now.
    fn check_quiet(&mut self, function: &str) {
        if self.watchdog_ctrl & (1 << 30) != 0 {
            self.misuse.push(format!(
                "{function} ran with the watchdog counting, which can reset the chip part way"
            ));
        }
        for (channel, ctrl) in self.dma_ctrl.iter().enumerate() {
            if ctrl & Self::DMA_EN != 0 && ctrl & Self::DMA_BUSY != 0 {
                self.misuse.push(format!(
                    "{function} ran with DMA channel {channel} transferring, which can write \
                     over RAM the driver uses"
                ));
            }
        }
    }

    fn code(name: &str) -> u32 {
        let b = name.as_bytes();
        u32::from(b[0]) | (u32::from(b[1]) << 8)
    }

    fn rom(&self, address: u32) -> u32 {
        match address {
            // Function table pointer at 0x14 (low half) and data table at 0x16.
            0x14 => Self::TABLE,
            // Lookup function pointer at 0x18.
            0x18 => 0x0181,
            a if (Self::TABLE..Self::TABLE + 4 * 7).contains(&a) => {
                let index = ((a - Self::TABLE) / 4) as usize;
                Self::FUNCTIONS
                    .get(index)
                    .map_or(0, |&(name, pc)| Self::code(name) | (pc << 16))
            }
            _ => 0,
        }
    }

    fn read(&mut self, address: u32) -> Option<u32> {
        match address {
            0..=0x3FFF => Some(self.rom(address)),
            Self::CHIP_ID => Some(0x2000_2927),
            Self::WATCHDOG_CTRL => Some(self.watchdog_ctrl),
            // Aborts finish at once.
            Self::DMA_CHAN_ABORT => Some(0),
            a if Self::dma_ctrl_channel(a).is_some() => {
                Self::dma_ctrl_channel(a).map(|channel| self.dma_ctrl[channel])
            }
            a if (Self::XIP_BASE..Self::XIP_BASE + 0x0100_0000).contains(&a) => {
                if self.xip == XipState::Commands {
                    self.misuse.push(format!(
                        "XIP read of {a:#010x} while the flash takes commands"
                    ));
                    return Some(0);
                }
                let offset = (a - Self::XIP_BASE) % self.flash.size;
                Some(self.flash.word(Self::XIP_BASE + offset))
            }
            _ => None,
        }
    }

    fn write(&mut self, address: u32, value: u32) -> bool {
        match address {
            Self::WATCHDOG_CTRL => {
                if value & (1 << 31) != 0 {
                    self.misuse
                        .push("the watchdog was triggered, which resets the chip".into());
                }
                self.watchdog_ctrl = value & !(1 << 31);
            }
            Self::DMA_CHAN_ABORT => {
                for channel in (0..12).filter(|c| value & (1 << c) != 0) {
                    if self.dma_ctrl[channel] & Self::DMA_EN != 0 {
                        self.misuse.push(format!(
                            "DMA channel {channel} was aborted while still enabled"
                        ));
                    }
                    self.dma_ctrl[channel] &= !Self::DMA_BUSY;
                }
            }
            a if Self::dma_ctrl_channel(a).is_some() => {
                let channel = Self::dma_ctrl_channel(a).expect("checked");
                // BUSY is read-only.
                let busy = self.dma_ctrl[channel] & Self::DMA_BUSY;
                self.dma_ctrl[channel] = (value & !Self::DMA_BUSY) | busy;
            }
            // The ROM and the XIP window ignore writes.
            a => {
                return a < 0x4000 || (Self::XIP_BASE..Self::XIP_BASE + 0x0100_0000).contains(&a);
            }
        }
        true
    }

    fn call(&mut self, pc: u32, args: [u32; 4], ram: &BTreeMap<u32, u32>) -> Option<u32> {
        let &(name, _) = Self::FUNCTIONS.iter().find(|&&(_, f)| f & !1 == pc & !1)?;
        self.rom_calls.push(name.to_owned());
        if matches!(name, "RE" | "RP") {
            self.check_quiet(if name == "RE" {
                "flash_range_erase"
            } else {
                "flash_range_program"
            });
        }
        let [a0, a1, a2, _] = args;
        let in_commands = self.xip == XipState::Commands;
        match name {
            "IF" => self.connected = true,
            "EX" => {
                if !self.connected {
                    self.misuse
                        .push("flash_exit_xip before connect_internal_flash".into());
                }
                self.xip = XipState::Commands;
            }
            "RE" => {
                if !in_commands {
                    self.misuse
                        .push("flash_range_erase outside command mode".into());
                } else if a0 % 4096 != 0 || a1 % 4096 != 0 {
                    self.misuse.push(format!(
                        "flash_range_erase({a0:#x}, {a1:#x}) is not sector-aligned"
                    ));
                } else {
                    self.flash.erase(Self::XIP_BASE + a0, a1);
                }
            }
            "RP" => {
                if !in_commands {
                    self.misuse
                        .push("flash_range_program outside command mode".into());
                } else if a0 % 256 != 0 || a2 % 256 != 0 {
                    self.misuse.push(format!(
                        "flash_range_program({a0:#x}, _, {a2:#x}) is not page-aligned"
                    ));
                } else {
                    for i in (0..a2).step_by(4) {
                        let word = ram.get(&(a1 + i)).copied().unwrap_or(0);
                        self.flash.program(Self::XIP_BASE + a0 + i, word);
                    }
                }
            }
            "FC" => {}
            "CX" => self.xip = XipState::CommandXip,
            _ => unreachable!("every simulated ROM function is handled"),
        }
        Some(0)
    }

    fn reset(&mut self) {
        self.xip = XipState::Xip;
        self.connected = false;
    }
}

impl Default for Rp2040Sim {
    fn default() -> Self {
        Self::new()
    }
}
