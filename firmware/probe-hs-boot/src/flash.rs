//! Flash erase and program in WCH's "fast" 256-byte page mode, at register level.
//!
//! Follows `FLASH_ErasePage_Fast` and `FLASH_ProgramPage_Fast` in WCH's CH32V30x
//! peripheral library. The flash access clock is HCLK / 2 (`FLASH_CTLR.SCKMOD` = 0) and
//! must not exceed 60 MHz while programming, so this runs with the core at 96 MHz.
//!
//! Addresses are offsets from the start of flash, as the code sees it (the 0x0000_0000
//! alias); the controller wants the 0x0800_0000 view.

use ch32_hal::pac;
use pac::flash::regs::{Addr, Ctlr, Keyr, Modekeyr};

/// Size of a fast-mode page.
pub const PAGE_SIZE: usize = 256;

const FLASH_BASE: u32 = 0x0800_0000;
const KEY1: u32 = 0x4567_0123;
const KEY2: u32 = 0xCDEF_89AB;

const CTLR_STRT: u32 = 1 << 6;
const CTLR_LOCK: u32 = 1 << 7;
const CTLR_FLOCK: u32 = 1 << 15;
const CTLR_PAGE_PG: u32 = 1 << 16;
const CTLR_PAGE_ER: u32 = 1 << 17;
const CTLR_PG_STRT: u32 = 1 << 21;

const STATR_BSY: u32 = 1 << 0;
const STATR_WR_BSY: u32 = 1 << 1;
const STATR_WRPRTERR: u32 = 1 << 4;
const STATR_EOP: u32 = 1 << 5;

/// The controller refused (the page is write-protected).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Protected;

fn ctlr() -> u32 {
    pac::FLASH.ctlr().read().0
}

fn set_ctlr(value: u32) {
    pac::FLASH.ctlr().write_value(Ctlr(value));
}

fn statr() -> u32 {
    pac::FLASH.statr().read().0
}

fn wait(mask: u32) {
    while statr() & mask != 0 {}
}

fn unlock() {
    let flash = pac::FLASH;
    flash.keyr().write_value(Keyr(KEY1));
    flash.keyr().write_value(Keyr(KEY2));
    flash.modekeyr().write_value(Modekeyr(KEY1));
    flash.modekeyr().write_value(Modekeyr(KEY2));
}

fn lock() {
    set_ctlr(ctlr() | CTLR_FLOCK | CTLR_LOCK);
}

fn check_and_clear() -> Result<(), Protected> {
    let status = statr();
    // Both flags clear by writing 1.
    pac::FLASH
        .statr()
        .write_value(pac::flash::regs::Statr(STATR_WRPRTERR | STATR_EOP));
    if status & STATR_WRPRTERR != 0 {
        Err(Protected)
    } else {
        Ok(())
    }
}

/// Erases the 256-byte page at `offset`.
pub fn erase_page(offset: u32) -> Result<(), Protected> {
    critical_section::with(|_| {
        unlock();
        set_ctlr(ctlr() | CTLR_PAGE_ER);
        pac::FLASH
            .addr()
            .write_value(Addr(FLASH_BASE + (offset & !0xFF)));
        set_ctlr(ctlr() | CTLR_STRT);
        wait(STATR_BSY);
        set_ctlr(ctlr() & !CTLR_PAGE_ER);
        let result = check_and_clear();
        lock();
        result
    })
}

/// Erases the page at `offset` and programs it with `data`.
pub fn erase_and_program(offset: u32, data: &[u8; PAGE_SIZE]) -> Result<(), Protected> {
    erase_page(offset)?;
    critical_section::with(|_| {
        unlock();
        let base = FLASH_BASE + (offset & !0xFF);
        set_ctlr(ctlr() | CTLR_PAGE_PG);
        wait(STATR_BSY);
        wait(STATR_WR_BSY);
        for (i, word) in data.as_chunks::<4>().0.iter().enumerate() {
            let value = u32::from_le_bytes(*word);
            // SAFETY: in page-program mode, word writes into the page load the controller's
            // page buffer; the address is inside the flash.
            unsafe { ((base + 4 * i as u32) as *mut u32).write_volatile(value) };
            wait(STATR_WR_BSY);
        }
        set_ctlr(ctlr() | CTLR_PG_STRT);
        wait(STATR_BSY);
        set_ctlr(ctlr() & !CTLR_PAGE_PG);
        let result = check_and_clear();
        lock();
        result
    })
}
