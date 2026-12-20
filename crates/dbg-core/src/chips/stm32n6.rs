//! STM32N6 (STM32N645, N647, N655, N657): a Cortex-M55 with no internal flash.
//!
//! The chip is recognised from the debug port's `TARGETID`, which carries the device ID
//! 0x486 and ST's designer code, so identification needs no memory access. Its debug port
//! has three access ports: an APB-AP (0) for the debug infrastructure, the AHB-AP (1)
//! that reaches the Cortex-M55, and an AXI-AP (2) on the system bus.
//!
//! Debug works only while the chip is in development boot (BOOT1 high), where the boot
//! ROM opens debug and waits. A system reset closes debug again on recent silicon, so
//! tools attach without resetting, leave the debug domain powered when they detach (see
//! [`keeps_debug_powered`](super::keeps_debug_powered)) and load programs into SRAM. Code runs from SRAM or
//! from external flash on XSPI2, which needs an external-flash loader this family does
//! not provide: [`flash_driver`](super::flash_driver) has none for it.
//!
//! Addresses are the secure aliases, which a core in development boot runs in. The
//! non-secure aliases of the SRAMs sit 0x1000_0000 lower.
//!
//! The memory map lists only the RAM that works from power-on: the TCMs and AXISRAM1 and
//! 2. AXISRAM3 to 6, the AHB SRAMs and the backup SRAM need their power or clocks turned
//! on first (RAMCFG, RCC, PWR), and a debugger access to unpowered SRAM can stall the bus
//! so that every later access faults until a power cycle. Leaving them out keeps RTT's
//! search for its control block, and any other walk over the map, away from them.

use super::Identity;
use crate::adi::DpRegister;
use crate::target::{GuardedRange, MemoryKind, MemoryRegion, Target};
use crate::{Probe, Result};

/// Device ID in `TARGETID.TPARTNO` bits 15:4 (and in `DBGMCU_IDCODE`).
pub const DEV_ID: u16 = 0x486;

/// `TARGETID` of the STM32N6 debug port: device ID 0x486, designer ST (JEP106 0x20).
pub const TARGETID: u32 = 0x0486_0041;

/// JEP106 code of STMicroelectronics in `TARGETID.TDESIGNER`.
const DESIGNER_ST: u16 = 0x020;

/// The access port that reaches the Cortex-M55.
pub const CORE_AP: u8 = 1;

/// What an STM32N6 that answers on its debug port but faults every access-port transfer
/// means, and what to do about it.
pub const DEBUG_CLOSED: &str = "the STM32N6 answers on its debug port but refuses access \
     to its core: its debug access is closed, or its bus is stuck after an access to \
     memory that was powered off. Set BOOT1 high and BOOT0 low (development boot) and \
     power-cycle the board; on recent silicon a reset closes debug access again";

/// Recognises an STM32N6 from the debug port's `TARGETID`. Debug ports older than DPv2
/// have no `TARGETID` and are not STM32N6s.
pub fn identify<P: Probe>(target: &mut Target<P>) -> Result<Option<Identity>> {
    if target.description().dpidr.version() < 2 {
        return Ok(None);
    }
    let targetid = target.debug_port().read_dp(DpRegister::TARGETID)?;
    if !is_stm32n6(targetid) {
        return Ok(None);
    }
    Ok(Some(describe()))
}

/// Whether a `TARGETID` value is an STM32N6's, at any revision.
pub fn is_stm32n6(targetid: u32) -> bool {
    let designer = ((targetid >> 1) & 0x7FF) as u16;
    let part = ((targetid >> 12) & 0xFFFF) as u16;
    designer == DESIGNER_ST && part >> 4 == DEV_ID
}

fn describe() -> Identity {
    const KIB: u64 = 1024;
    let ram =
        |name: &str, start: u64, size: u64| MemoryRegion::new(name, MemoryKind::Ram, start, size);
    let memory = vec![
        ram("ITCM", 0x1000_0000, 64 * KIB),
        MemoryRegion::new("Boot ROM", MemoryKind::Rom, 0x1800_0000, 128 * KIB),
        ram("DTCM", 0x3000_0000, 128 * KIB),
        ram("AXISRAM1", 0x3400_0000, 1024 * KIB),
        ram("AXISRAM2", 0x3410_0000, 1024 * KIB),
        MemoryRegion::new(
            "Peripherals (non-secure 0x4000_0000, secure 0x5000_0000)",
            MemoryKind::Peripheral,
            0x4000_0000,
            0x2000_0000,
        ),
        MemoryRegion::new(
            "XSPI2 external flash (memory-mapped; needs an external-flash loader)",
            MemoryKind::Flash,
            0x7000_0000,
            0x1000_0000,
        ),
        MemoryRegion::new(
            "Cortex-M system",
            MemoryKind::Peripheral,
            0xE000_0000,
            0x2000_0000,
        ),
    ];
    let bsec = |start: u64| GuardedRange {
        start,
        size: 4 * KIB,
        what: "STM32N6 BSEC (OTP fuses)".into(),
        consequence: "programs one-time fuses, which can lock debug, fix the boot mode or \
                      store keys for good"
            .into(),
    };
    Identity {
        name: "STM32N6".into(),
        family: Some("stm32n6".into()),
        vendor: Some("STMicroelectronics".into()),
        memory,
        guarded: vec![bsec(0x4600_9000), bsec(0x5600_9000)],
        flash_algorithms: Vec::new(),
        source: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targetid_matches_every_revision_but_no_other_part() {
        assert!(is_stm32n6(TARGETID));
        assert!(is_stm32n6(0x1486_0041), "revision B");
        // STM32U5 (0x482) and STM32H7 (0x450) are other DPv2 parts from ST.
        assert!(!is_stm32n6(0x0482_0041));
        assert!(!is_stm32n6(0x0450_0041));
        // Same part number from another designer (the RP2040's).
        assert!(!is_stm32n6(0x0486_0927));
    }

    #[test]
    fn only_ram_that_works_from_power_on_is_listed() {
        let ram: Vec<String> = describe()
            .memory
            .into_iter()
            .filter(|r| r.kind == MemoryKind::Ram)
            .map(|r| r.name)
            .collect();
        assert_eq!(ram, ["ITCM", "DTCM", "AXISRAM1", "AXISRAM2"]);
    }

    #[test]
    fn regions_do_not_overlap_and_fuses_are_guarded_in_both_aliases() {
        let identity = describe();
        let mut regions = identity.memory.clone();
        regions.sort_by_key(|r| r.start);
        for pair in regions.windows(2) {
            assert!(pair[0].end() <= pair[1].start, "{pair:?}");
        }
        for address in [0x4600_9000u64, 0x5600_9FFC] {
            assert!(identity.guarded.iter().any(|g| g.overlaps(address, 4)));
        }
    }
}
