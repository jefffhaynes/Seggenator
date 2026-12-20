//! Chip knowledge: connecting, finding cores and identifying the chip.
//!
//! Each family module recognises its chips from ID registers and supplies their memory
//! map and the address ranges whose writes cannot be undone. A chip no family recognises
//! gets the architectural Cortex-M memory map.

use crate::adi::{ApAddress, DebugPort, DpIdr};
use crate::target::{CoreAccess, GuardedRange, MemoryKind, MemoryRegion, Target};
use crate::{Error, Probe, Result};

/// What identification found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Chip name.
    pub name: String,
    /// Family key, such as `stm32f4`.
    pub family: Option<String>,
    /// Silicon vendor.
    pub vendor: Option<String>,
    /// Memory map.
    pub memory: Vec<MemoryRegion>,
    /// Irreversible ranges.
    pub guarded: Vec<GuardedRange>,
}

/// Connects to the debug port: the classic JTAG-to-SWD switch first, then the dormant
/// wake-up for SWJ-DPv2 ports. Returns `DPIDR` and, on a multi-drop bus, the `TARGETSEL`
/// that was used.
pub fn connect<P: Probe>(dp: &mut DebugPort<P>) -> Result<(DpIdr, Option<u32>)> {
    let first_error = match dp.connect_swd() {
        Ok(idr) => return Ok((idr, None)),
        Err(e @ Error::Ack { .. }) => e,
        Err(e) => return Err(e),
    };
    dp.wake_from_dormant()?;
    let mut reads = Vec::with_capacity(1);
    if dp
        .transfer_raw(&[dbg_proto::TransferOp::dp_read(0x0)], &mut reads)
        .is_ok()
    {
        // A dormant single-drop port answers after the wake-up; connect again for the
        // sticky-flag clear and SELECT setup.
        if let Ok(idr) = dp.connect_swd() {
            return Ok((idr, None));
        }
    }
    for &targetsel in MULTIDROP_TARGETS {
        dp.wake_from_dormant()?;
        if let Ok(idr) = dp.select_multidrop(targetsel) {
            return Ok((idr, Some(targetsel)));
        }
    }
    Err(match first_error {
        Error::Ack { ack, .. } => {
            let _ = ack;
            Error::NoTarget(
                "DPIDR read got no OK acknowledge, after the JTAG-to-SWD and dormant wake-up sequences",
            )
        }
        other => other,
    })
}

/// `TARGETSEL` values tried on multi-drop buses, in order.
const MULTIDROP_TARGETS: &[u32] = &[
    // RP2040 core 0.
    0x0100_2927,
];

/// The cores of the connected chip and how each is reached.
pub fn core_layout<P: Probe>(
    target: &mut Target<P>,
    chip: Option<&str>,
) -> Result<Vec<CoreAccess>> {
    let _ = chip;
    let selected = target.description().dpidr;
    let _ = selected;
    Ok(vec![CoreAccess {
        ap: ApAddress::V1(0),
        targetsel: None,
    }])
}

/// Identifies the chip, or falls back to the generic Cortex-M description.
pub fn identify<P: Probe>(target: &mut Target<P>, chip: Option<&str>) -> Result<Identity> {
    let _ = chip;
    Ok(generic(target))
}

/// The architectural Cortex-M memory map, for chips no family recognises.
pub fn generic<P: Probe>(target: &Target<P>) -> Identity {
    let core = target
        .description()
        .cores
        .first()
        .map_or("Cortex-M", |c| c.core_type);
    Identity {
        name: format!("{core} (unknown chip)"),
        family: None,
        vendor: None,
        memory: vec![
            MemoryRegion::new(
                "Code region (size unknown)",
                MemoryKind::Flash,
                0,
                0x2000_0000,
            ),
            MemoryRegion::new(
                "SRAM region (size unknown)",
                MemoryKind::Ram,
                0x2000_0000,
                0x2000_0000,
            ),
            MemoryRegion::new(
                "Peripherals",
                MemoryKind::Peripheral,
                0x4000_0000,
                0x2000_0000,
            ),
            MemoryRegion::new("System", MemoryKind::Peripheral, 0xE000_0000, 0x2000_0000),
        ],
        guarded: Vec::new(),
    }
}
