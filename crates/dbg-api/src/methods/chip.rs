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
