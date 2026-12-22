//! `fault.*`: why the target crashed.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handle::SessionHandle;
use crate::method::method;
use crate::reply::Reply;
use crate::state::Location;
use crate::values::{Addr, Word};

use super::core::{Frame, RttTail};

/// Diagnose a fault on a halted core: decode the fault status registers, unwind the
/// exception frame, and name the faulting instruction's function and source line, the
/// call stack as it was before the exception, and the last RTT lines. Call it when the
/// state block's halt_reason is a fault or lockup, or the PC is in a fault handler.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FaultDiagnose {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Core index from chip.info. Defaults to 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<u8>,
    /// Include the call stack from the faulting instruction outwards.
    #[serde(default = "super::yes")]
    pub backtrace: bool,
    /// RTT lines to include from before the fault, 0 to 20.
    #[serde(default = "five")]
    pub rtt_lines: u32,
}

fn five() -> u32 {
    5
}

impl Default for FaultDiagnose {
    fn default() -> Self {
        FaultDiagnose {
            session: None,
            core: None,
            backtrace: true,
            rtt_lines: 5,
        }
    }
}

/// A fault in brief, as run_until reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FaultBrief {
    /// The exception taken, such as "HardFault", "UsageFault", "BusFault", "MemManage" or
    /// "SecureFault"; "Lockup" when the core locked up.
    pub exception: String,
    /// The decoded causes, most specific first, such as "DIVBYZERO".
    pub causes: Vec<String>,
    /// The faulting instruction's location.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
}

/// A fault diagnosis.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Diagnosis {
    /// Whether the core is in a fault: in a fault handler, locked up, or halted on a fault.
    pub faulted: bool,
    /// The exception taken, when faulted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exception: Option<String>,
    /// When a configurable fault escalated to HardFault, the fault it started as.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalated_from: Option<String>,
    /// The decoded causes, most specific first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub causes: Vec<FaultCause>,
    /// The data address that faulted (MMFAR or BFAR), when the hardware recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault_address: Option<FaultAddress>,
    /// Where the faulting instruction is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    /// The registers the core stacked on exception entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<ExceptionFrame>,
    /// The fault status registers, raw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registers: Option<FaultRegisters>,
    /// The call stack from the faulting instruction outwards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub backtrace: Vec<Frame>,
    /// RTT lines from before the fault.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_tail: Option<RttTail>,
}

/// One decoded fault cause.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FaultCause {
    /// The status bit's name, such as "DIVBYZERO", "PRECISERR" or "INVSTATE".
    pub code: String,
    /// What it means, such as "integer divide by zero".
    pub description: String,
}

/// A faulting data address and what it falls in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FaultAddress {
    /// The address.
    pub address: Addr,
    /// What is there, such as "g_buffer+0x40", "SRAM1", or "unmapped".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points_to: Option<String>,
}

/// Registers stacked on exception entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExceptionFrame {
    /// Which stack the frame is on: "msp" or "psp".
    pub stack: String,
    /// Stack pointer at the frame.
    pub sp: Addr,
    /// Stacked R0.
    pub r0: Word,
    /// Stacked R1.
    pub r1: Word,
    /// Stacked R2.
    pub r2: Word,
    /// Stacked R3.
    pub r3: Word,
    /// Stacked R12.
    pub r12: Word,
    /// Stacked LR: the return address of the faulting function.
    pub lr: Word,
    /// Stacked PC: the faulting instruction, or the next one for imprecise faults.
    pub pc: Word,
    /// Stacked xPSR.
    pub xpsr: Word,
    /// Whether the frame includes floating-point registers.
    pub fp_context: bool,
}

/// Fault status registers. Absent members do not exist on this core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FaultRegisters {
    /// Configurable Fault Status Register.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfsr: Option<Word>,
    /// HardFault Status Register.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hfsr: Option<Word>,
    /// MemManage Fault Address Register.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmfar: Option<Word>,
    /// BusFault Address Register.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bfar: Option<Word>,
    /// SecureFault Status Register.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sfsr: Option<Word>,
    /// SecureFault Address Register.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sfar: Option<Word>,
}

method!(FaultDiagnose => "fault.diagnose", Observe, Reply<Diagnosis>, "Decode a fault: cause, faulting line, stack and logs.", idempotent = true);
