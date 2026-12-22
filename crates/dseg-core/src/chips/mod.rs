//! Chip knowledge: connecting, finding cores, identifying the chip and programming its
//! flash.
//!
//! Each family module recognises its chips from ID registers and supplies their memory
//! map, the address ranges whose writes cannot be undone, and a flash driver:
//!
//! - [`stm32f4`]: STM32F4 lines, from `DBGMCU_IDCODE`.
//! - [`nrf52`]: nRF52805 to nRF52840, from `FICR.INFO.PART`.
//! - [`rp2040`]: RP2040, from `CHIP_ID`, with both cores on the multi-drop bus.
//! - [`stm32n6`]: STM32N6, from the debug port's `TARGETID`, with its core behind access
//!   port 1; SRAM only, as its external flash needs a loader.
//!
//! Chips outside these families can be described from outside, typically from a
//! CMSIS-Pack read by `dseg-pack`: a [`ChipDefinition`] gives the memory map and the
//! vendor's flash algorithms, which [`flash_driver`] runs through
//! [`crate::flash::cmsis::CmsisFlash`].
//!
//! A chip no family recognises and nothing describes gets the architectural Cortex-M
//! memory map and no flash driver.

pub mod nrf52;
pub mod rp2040;
pub mod stm32f4;
pub mod stm32n6;

use dseg_proto::Ack;

use crate::adi::{ApAddress, DebugPort, DpIdr};
use crate::flash::cmsis::{CmsisFlash, CmsisFlashRegion};
use crate::flash::{FlashDriver, Workspace};
use crate::target::{
    CoreAccess, GuardedRange, MemoryKind, MemoryRegion, Target, TargetDescription,
};
use crate::{Error, Probe, Result};

/// Chip families, by the key [`Identity::family`] uses.
pub const FAMILIES: &[&str] = &["stm32f4", "nrf52", "rp2040", "stm32n6"];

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
    /// CMSIS flash algorithms, for chips described by a [`ChipDefinition`].
    pub flash_algorithms: Vec<CmsisFlashRegion>,
    /// Where a [`ChipDefinition`] came from.
    pub source: Option<String>,
}

/// A chip described from outside the built-in families, such as from a CMSIS-Pack's
/// device description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChipDefinition {
    /// Chip name, such as `STM32L476RGTx`.
    pub name: String,
    /// Silicon vendor.
    pub vendor: Option<String>,
    /// The core the chip should have, such as `Cortex-M4`, as [`CpuId::core`] names it;
    /// attaching fails if the core answers as another. `None` skips the check.
    ///
    /// [`CpuId::core`]: crate::cortex_m::CpuId::core
    pub core: Option<String>,
    /// The ADIv5 access port in front of the core, when the description names one.
    pub access_port: Option<u8>,
    /// The memory map. Flash regions need an erase size to be programmed.
    pub memory: Vec<MemoryRegion>,
    /// Ranges whose writes cannot be undone.
    pub guarded: Vec<GuardedRange>,
    /// Flash algorithms for the flash regions.
    pub flash_algorithms: Vec<CmsisFlashRegion>,
    /// Where the description came from, such as `CMSIS-Pack Keil.STM32L4xx_DFP 3.1.0`.
    pub source: String,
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
        .transfer_raw(&[dseg_proto::TransferOp::dp_read(0x0)], &mut reads)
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
    // The answer to the first DPIDR read, after the classic JTAG-to-SWD switch, says the
    // most about why nothing answered.
    Err(match first_error {
        Error::Ack { ack, .. } => Error::NoTarget(match ack {
            dseg_proto::Ack::NoResponse => {
                "DPIDR read got no acknowledge, after the JTAG-to-SWD and dormant wake-up sequences"
            }
            dseg_proto::Ack::Wait => {
                "DPIDR read got WAIT instead of OK, after the JTAG-to-SWD and dormant wake-up sequences"
            }
            dseg_proto::Ack::Fault => {
                "DPIDR read got FAULT instead of OK, after the JTAG-to-SWD and dormant wake-up \
                 sequences; a debug port never answers that read with FAULT, so the probe and \
                 the target are out of step (wiring, signal quality or the probe's sampling)"
            }
            dseg_proto::Ack::ParityError => {
                "DPIDR read failed its parity check, after the JTAG-to-SWD and dormant wake-up \
                 sequences"
            }
            dseg_proto::Ack::Ok => {
                "DPIDR read got no OK acknowledge, after the JTAG-to-SWD and dormant wake-up sequences"
            }
        }),
        other => other,
    })
}

/// `TARGETSEL` values tried on multi-drop buses, in order.
const MULTIDROP_TARGETS: &[u32] = &[rp2040::TARGETSEL_CORE0];

/// The cores of the connected chip and how each is reached: the core behind the system
/// MEM-AP of the connected debug port (see [`core_ap`]), plus the RP2040's second core
/// when it answers.
pub fn core_layout<P: Probe>(
    target: &mut Target<P>,
    chip: Option<&str>,
) -> Result<Vec<CoreAccess>> {
    let _ = chip;
    let selected = target.multidrop_target();
    let ap = if selected.is_none() {
        core_ap(target)?
    } else {
        ApAddress::V1(0)
    };
    let mut cores = vec![CoreAccess {
        ap,
        targetsel: selected,
    }];
    if selected == Some(rp2040::TARGETSEL_CORE0)
        && target.probe_multidrop(rp2040::TARGETSEL_CORE1)?
    {
        cores.push(CoreAccess {
            ap: ApAddress::V1(0),
            targetsel: Some(rp2040::TARGETSEL_CORE1),
        });
    }
    Ok(cores)
}

/// `IDR.CLASS` of a MEM-AP.
const AP_CLASS_MEM: u32 = 0b1000;

/// `IDR.TYPE` values of MEM-APs onto AHB: AHB3, AHB5, and AHB5 with enhanced `HPROT`.
const AP_TYPES_AHB: [u32; 3] = [0x1, 0x5, 0x8];

/// The access port that reaches the core: access port 0, unless that is a MEM-AP onto a
/// bus other than AHB (such as the APB-AP for debug components that comes first on the
/// STM32N6), in which case the first AHB MEM-AP among access ports 1 to 7. ADIv6 debug
/// ports keep access port 0.
pub fn core_ap<P: Probe>(target: &mut Target<P>) -> Result<ApAddress> {
    let first = ApAddress::V1(0);
    if target.description().dpidr.version() >= 3 {
        return Ok(first);
    }
    let is_mem = |idr: u32| (idr >> 13) & 0xF == AP_CLASS_MEM;
    let is_ahb = |idr: u32| AP_TYPES_AHB.contains(&(idr & 0xF));
    match ap_idr(target, 0)? {
        Some(idr) if is_mem(idr) && !is_ahb(idr) => {}
        _ => return Ok(first),
    }
    for apsel in 1..=7 {
        if let Some(idr) = ap_idr(target, apsel)?
            && is_mem(idr)
            && is_ahb(idr)
        {
            return Ok(ApAddress::V1(apsel));
        }
    }
    Ok(first)
}

/// Explains a fault met while finding the cores, when the chip is one known to close
/// debug access: an STM32N6 out of development boot, or reset since it entered it,
/// answers on its debug port (so `TARGETID` still identifies it) but faults every
/// access-port transfer. Other errors come back unchanged.
pub(crate) fn explain_core_fault<P: Probe>(target: &mut Target<P>, error: Error) -> Error {
    if !matches!(
        error,
        Error::Ack {
            ack: Ack::Fault,
            ..
        }
    ) || target.description().dpidr.version() < 2
    {
        return error;
    }
    let dp = target.debug_port();
    if dp.clear_sticky_errors().is_err() {
        return error;
    }
    match dp.read_dp(crate::adi::DpRegister::TARGETID) {
        Ok(targetid) if stm32n6::is_stm32n6(targetid) => Error::NoTarget(stm32n6::DEBUG_CLOSED),
        _ => error,
    }
}

/// Whether detaching should leave the debug domain powered. On the STM32N6, the debug
/// access the boot ROM opened in development boot does not survive a reset and may not
/// survive the debug domain powering down, after which every attach faults until the
/// board is power-cycled; leaving it powered keeps the next attach working.
pub fn keeps_debug_powered(description: &TargetDescription) -> bool {
    description.family.as_deref() == Some("stm32n6")
}

/// Whether a reset would close the chip's debug access. On the STM32N6 in development
/// boot, the boot ROM opens debug once after power-on; a system reset, or the reset line,
/// closes it again on recent silicon until the board is power-cycled, and a reset would
/// halt in the boot ROM rather than in the program loaded into RAM anyway. Debuggers
/// restart such chips' programs from their vector table instead (see ST's "STM32N6 debug
/// and programming workflows", which has IDEs use no reset at all).
pub fn resets_close_debug(description: &TargetDescription) -> bool {
    description.family.as_deref() == Some("stm32n6")
        || description
            .name
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("STM32N6"))
}

/// Reads an ADIv5 access port's `IDR`, treating a fault as "no access port there".
fn ap_idr<P: Probe>(target: &mut Target<P>, apsel: u8) -> Result<Option<u32>> {
    let dp = target.debug_port();
    match dp.read_ap(ApAddress::V1(apsel), 0xFC) {
        Ok(0) => Ok(None),
        Ok(idr) => Ok(Some(idr)),
        Err(Error::Ack { .. }) => {
            dp.clear_sticky_errors()?;
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Identifies the chip, or falls back to the generic Cortex-M description.
///
/// `chip` names the chip to expect instead of searching every family: a name starting
/// with a family key (`STM32F407`, `nRF52840`, `RP2040`, in any case), or `generic` for
/// the generic description. The chip must still answer its family's identification.
pub fn identify<P: Probe>(target: &mut Target<P>, chip: Option<&str>) -> Result<Identity> {
    if let Some(name) = chip {
        let lower = name.to_ascii_lowercase();
        if lower == "generic" || lower == "cortex-m" {
            return Ok(generic(target));
        }
        let family = FAMILIES
            .iter()
            .find(|f| lower.starts_with(*f))
            .ok_or_else(|| {
                Error::Target(format!(
                    "no support for chip {name}; known families: STM32F4, STM32N6, nRF52, \
                     RP2040 (or \"generic\")"
                ))
            })?;
        return identify_family(target, family)?.ok_or_else(|| {
            Error::Target(format!(
                "chip {name} was requested, but the target does not answer as one"
            ))
        });
    }
    let multidrop = target.multidrop_target().is_some();
    // The STM32N6 check reads only a debug-port register, so it comes first.
    let order: &[&str] = if multidrop || target.description().dpidr.0 == rp2040::DPIDR {
        &["stm32n6", "rp2040", "stm32f4", "nrf52"]
    } else {
        // STM32F4 before nRF52: on other chips its ID register faults or reads as zero,
        // while the nRF52 FICR address is ordinary RAM on some STM32s.
        &["stm32n6", "stm32f4", "nrf52", "rp2040"]
    };
    for family in order {
        if let Some(identity) = identify_family(target, family)? {
            return Ok(identity);
        }
    }
    Ok(generic(target))
}

fn identify_family<P: Probe>(target: &mut Target<P>, family: &str) -> Result<Option<Identity>> {
    match family {
        "stm32f4" => stm32f4::identify(target),
        "nrf52" => nrf52::identify(target),
        "rp2040" => rp2040::identify(target),
        "stm32n6" => stm32n6::identify(target),
        _ => Ok(None),
    }
}

/// The identity a [`ChipDefinition`] gives, once the core is checked against it.
pub fn identify_defined<P: Probe>(
    target: &Target<P>,
    definition: &ChipDefinition,
) -> Result<Identity> {
    let found = target.description().cores.first().map(|c| c.core_type);
    if let (Some(expected), Some(found)) = (definition.core.as_deref(), found)
        && found != "Cortex-M"
        && !expected.eq_ignore_ascii_case(found)
    {
        return Err(Error::Target(format!(
            "{} has a {expected} core ({}), but the target's core answers as a {found}; \
             check the chip name",
            definition.name, definition.source
        )));
    }
    Ok(Identity {
        name: definition.name.clone(),
        family: None,
        vendor: definition.vendor.clone(),
        memory: definition.memory.clone(),
        guarded: definition.guarded.clone(),
        flash_algorithms: definition.flash_algorithms.clone(),
        source: Some(definition.source.clone()),
    })
}

/// Reads a word, treating a bus fault as "nothing there": the sticky error is cleared
/// and the result is `None`.
pub(crate) fn try_read<P: Probe>(target: &mut Target<P>, address: u32) -> Result<Option<u32>> {
    match target.read_u32(u64::from(address)) {
        Ok(value) => Ok(Some(value)),
        Err(Error::Ack {
            ack: Ack::Fault, ..
        }) => {
            target.debug_port().clear_sticky_errors()?;
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// A flash driver for the described chip, if its family has one or the description
/// carries CMSIS flash algorithms. Family drivers use the first 8 KiB of RAM at
/// `0x2000_0000` (see [`Workspace`]); CMSIS algorithms use the RAM their description
/// gives them.
pub fn flash_driver(description: &TargetDescription) -> Option<Box<dyn FlashDriver>> {
    if description.family.is_none() && !description.flash_algorithms.is_empty() {
        // An algorithm that does not fit its RAM is reported when flashing starts.
        return Some(match CmsisFlash::new(&description.flash_algorithms) {
            Ok(driver) => Box::new(driver),
            Err(e) => Box::new(Unusable(e.to_string())),
        });
    }
    let ram = description.memory.iter().find(|r| {
        r.kind == MemoryKind::Ram && r.start == 0x2000_0000 && r.size >= u64::from(Workspace::SIZE)
    })?;
    let workspace = Workspace::at(ram.start as u32);
    let flash_size = |start: u64, end: u64| -> u32 {
        description
            .memory
            .iter()
            .filter(|r| r.kind == MemoryKind::Flash && r.erase_size.is_some())
            .filter(|r| r.start >= start && r.start < end)
            .map(|r| r.size as u32)
            .sum()
    };
    match description.family.as_deref()? {
        "stm32f4" => {
            let size = flash_size(0x0800_0000, 0x0820_0000);
            Some(Box::new(stm32f4::Stm32F4Flash::new(
                workspace,
                size,
                stm32f4::Stm32F4Flash::is_dual_bank(&description.memory, size),
            )))
        }
        "nrf52" => Some(Box::new(nrf52::Nrf52Flash::new(
            workspace,
            flash_size(0, 0x1000_0000),
        ))),
        "rp2040" => Some(Box::new(rp2040::Rp2040Flash::new(workspace))),
        _ => None,
    }
}

/// A flash driver that fails with the reason no usable driver could be made.
#[derive(Debug)]
struct Unusable(String);

impl FlashDriver for Unusable {
    fn write_unit(&self) -> u32 {
        4
    }

    fn max_program_len(&self) -> u32 {
        4
    }

    fn begin(&mut self, _mem: &mut dyn crate::MemoryAccess) -> Result<()> {
        Err(Error::Flash(self.0.clone()))
    }

    fn erase(
        &mut self,
        _mem: &mut dyn crate::MemoryAccess,
        _address: u32,
        _len: u32,
    ) -> Result<()> {
        Err(Error::Flash(self.0.clone()))
    }

    fn program(
        &mut self,
        _mem: &mut dyn crate::MemoryAccess,
        _address: u32,
        _data: &[u8],
    ) -> Result<()> {
        Err(Error::Flash(self.0.clone()))
    }

    fn end(&mut self, _mem: &mut dyn crate::MemoryAccess) -> Result<()> {
        Ok(())
    }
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
        flash_algorithms: Vec::new(),
        source: None,
    }
}
