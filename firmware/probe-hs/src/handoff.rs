//! What the application and the bootloader (`firmware/probe-hs-boot`) agree on: the flash
//! layout and how the application asks to restart into the bootloader.
//!
//! Both crates compile this file, so the two sides can't disagree.
//!
//! # Flash layout
//!
//! The CH32V305GBU6 runs code from flash at 0x0000_0000 (an alias of 0x0800_0000). Only
//! the first 128 KiB are zero-wait; the rest of the code flash is slower and, above
//! 120 MHz, needs the core clock halved to be read at all (WCH's flash example notes), so
//! both programs live in the first 128 KiB:
//!
//! | Range | Contents |
//! |---|---|
//! | `0x0000_0000`..`APP_ORIGIN` | bootloader, write-protected |
//! | `APP_ORIGIN`..`APP_END` | application, its vector table first |
//!
//! # Entering the bootloader
//!
//! The QFN-28 package ties BOOT0 low inside, so WCH's own ROM bootloader can't be
//! reached without a debugger. Instead:
//!
//! 1. The application writes [`REQUEST_MAGIC`] into backup registers 1 and 2 and resets
//!    the chip (on a DFU detach from the host, or a vendor command).
//! 2. The bootloader starts, finds the magic, clears it and stays in DFU mode.
//! 3. It also stays when the application area is empty or its first word isn't a jump,
//!    and when the BOOT button (PC3) is held while the probe is plugged in.
//!
//! The backup registers keep their value across a system reset but not a power cycle, so a
//! stale request can't trap the probe in the bootloader.

// The application uses only part of this file; the bootloader uses the rest.
#![allow(dead_code)]

use ch32_hal::pac;

/// Start of the bootloader.
pub const BOOT_ORIGIN: u32 = 0x0000_0000;
/// Flash reserved for the bootloader.
pub const BOOT_SIZE: u32 = 32 * 1024;
/// Start of the application (its vector table).
pub const APP_ORIGIN: u32 = BOOT_ORIGIN + BOOT_SIZE;
/// End of the zero-wait flash, and of the application.
pub const APP_END: u32 = 128 * 1024;
/// Flash available to the application.
pub const APP_SIZE: u32 = APP_END - APP_ORIGIN;

/// The value an erased flash word reads as on the CH32V30x (not all ones).
pub const ERASED_WORD: u32 = 0xE339_E339;

/// Written to the backup registers to ask the bootloader to stay in DFU mode.
pub const REQUEST_MAGIC: u32 = 0xB007_DF00;

fn backup_domain_writable() {
    pac::RCC.apb1pcenr().modify(|w| {
        w.set_pwren(true);
        w.set_bkpen(true);
    });
    pac::PWR.ctlr().modify(|w| w.set_dbp(true));
}

/// Leaves a request for the bootloader to stay in DFU mode after the next reset.
pub fn request_bootloader() {
    backup_domain_writable();
    let bkp = pac::BKP;
    bkp.datar(0).write(|w| w.set_d(REQUEST_MAGIC as u16));
    bkp.datar(1)
        .write(|w| w.set_d((REQUEST_MAGIC >> 16) as u16));
}

/// Reads and clears a pending request.
pub fn take_request() -> bool {
    backup_domain_writable();
    let bkp = pac::BKP;
    let low = u32::from(bkp.datar(0).read().d());
    let high = u32::from(bkp.datar(1).read().d());
    bkp.datar(0).write(|w| w.set_d(0));
    bkp.datar(1).write(|w| w.set_d(0));
    (high << 16 | low) == REQUEST_MAGIC
}

/// Resets the whole chip through the interrupt controller.
pub fn system_reset() -> ! {
    // PFIC_CFGR: key 0xBEEF in the upper half, bit 7 (SYSRESET) requests the reset.
    pac::PFIC
        .cfgr()
        .write_value(pac::pfic::regs::Cfgr(0xBEEF_0080));
    loop {
        core::hint::spin_loop();
    }
}
