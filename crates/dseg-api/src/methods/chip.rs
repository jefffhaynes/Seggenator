//! `chip.*`: what the target is.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handle::SessionHandle;
use crate::method::method;
use crate::reply::Reply;
use crate::values::Addr;

/// Describe the chip: its cores, memory map, flash and debug features such as the number
/// of hardware breakpoints.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChipInfo {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
}

/// A chip in detail.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ChipDetail {
    /// Chip name, or the core name when the chip is unknown.
    pub name: String,
    /// Vendor, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// The cores.
    pub cores: Vec<CoreInfo>,
    /// Memory regions, by address.
    pub memory: Vec<MemoryRegion>,
    /// Debug features.
    pub debug: DebugFeatures,
    /// Where the chip's description came from when it is not one the server knows itself,
    /// such as "CMSIS-Pack Keil.STM32L4xx_DFP 2.7.0".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// One core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CoreInfo {
    /// Index used by the `core` parameter.
    pub index: u8,
    /// Architecture, such as "Cortex-M4F" or "RISC-V RV32IMAC".
    pub arch: String,
    /// Whether it has a floating-point unit.
    pub fpu: bool,
    /// Whether it has TrustZone (Armv8-M Security Extension).
    pub trustzone: bool,
}

/// One region of the memory map.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemoryRegion {
    /// Name, such as "FLASH", "SRAM1" or "CCMRAM".
    pub name: String,
    /// "flash", "ram", "rom" or "peripheral".
    pub kind: String,
    /// Start address.
    pub start: Addr,
    /// Size in bytes.
    pub size: u64,
}

/// Debug features of the target and probe together.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DebugFeatures {
    /// Hardware breakpoint comparators. Breakpoints in flash use these.
    pub breakpoints: u8,
    /// Data watchpoint comparators.
    pub watchpoints: u8,
    /// Whether memory can be read while the core runs.
    pub background_reads: bool,
    /// Whether SWO trace is available.
    pub swo: bool,
}

method!(ChipInfo => "chip.info", Observe, Reply<ChipDetail>, "Cores, memory map, flash and debug features.", idempotent = true);

/// Find chips by name in the CMSIS-Packs on the server's machine, for session.open's chip.
/// Chips of the built-in families (STM32F4, STM32N6, nRF52 and RP2040) need no pack; any
/// other Cortex-M chip needs its vendor's device family pack, installed in the CMSIS pack
/// root or given as pack.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChipSearch {
    /// Part of a chip name, such as "STM32L476" or "nrf5340". Case does not matter.
    pub query: String,
    /// A CMSIS-Pack to search first: a .pack or .pdsc file, an unpacked pack, or a
    /// directory of packs, on the server's machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
    /// The most chips to list. Defaults to 20.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Chips found in CMSIS-Packs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ChipMatches {
    /// The chips, by name.
    pub chips: Vec<ChipMatch>,
    /// Whether more chips matched than were listed.
    pub truncated: bool,
    /// Where packs were looked for, in order: this call's pack, the server's packs, then
    /// the CMSIS pack root.
    pub searched: Vec<String>,
}

/// A chip a CMSIS-Pack describes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChipMatch {
    /// The name to pass as session.open's chip.
    pub name: String,
    /// Silicon vendor.
    pub vendor: String,
    /// Family, such as "STM32L4 Series".
    pub family: String,
    /// Cores, such as "Cortex-M4". A multi-core chip lists each as "Pname: core"; open one
    /// with a chip of "name:Pname".
    pub cores: Vec<String>,
    /// Bytes of flash the pack's flash algorithms program.
    pub flash: u64,
    /// Bytes of RAM.
    pub ram: u64,
    /// The pack, as "Vendor.Name version".
    pub pack: String,
}

method!(ChipSearch => "chip.search", Observe, Reply<ChipMatches>, "Find chip names in CMSIS-Packs for session.open.", idempotent = true);
