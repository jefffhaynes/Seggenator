//! `session.*`: attaching to a target and loading its firmware image.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handle::{ProbeHandle, SessionHandle};
use crate::method::{Method, method};
use crate::reply::Reply;
use crate::state::{ImageStatus, State};
use crate::tier::Tier;
use crate::values::Addr;

use super::breakpoint::BreakpointInfo;

/// Attach to the target behind a probe and open a session on it. Returns the session
/// handle that every other call takes, plus the chip and the target's state. Opening is
/// non-invasive by default: the core keeps running. If a session is already open on the
/// probe, this returns it instead of opening a second one, so several clients share it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionOpen {
    /// Probe from probe.list. May be left out when exactly one probe is plugged in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe: Option<ProbeHandle>,
    /// Chip name, such as "STM32F407VG" or "nRF52840". Left out, the chip is detected
    /// from its debug registers. Chips outside the built-in families (STM32F4, STM32N6,
    /// nRF52 and RP2040) are described by CMSIS-Packs: chip.search finds their names.
    /// "riscv" opens a RISC-V chip over JTAG, with each hart of its Debug Module as a
    /// core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chip: Option<String>,
    /// A CMSIS-Pack describing the chip: a .pack or .pdsc file, an unpacked pack, or a
    /// directory of packs, on the server's machine. Searched before the server's own packs
    /// and those installed in the CMSIS pack root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
    /// Path of the firmware ELF, for symbols and source lines. Can also be set later with
    /// session.load_image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// How to connect: "attach" leaves the core running, "halt" halts it where it is,
    /// "reset_halt" resets it and halts at the reset vector.
    #[serde(default)]
    pub connect: ConnectMode,
    /// SWD/JTAG clock in kHz. Left out, the probe's default is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_khz: Option<u32>,
    /// Halt the core when it takes any fault, so that the fault and the state that led
    /// to it can be examined and core.run_until can stop on it. While the session is open
    /// the firmware's own fault handlers then never run, such as a panic handler that
    /// logs over RTT or recovery through a watchdog reset; pass false for firmware that
    /// relies on them. Left out: true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catch_faults: Option<bool>,
}

/// How session.open connects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConnectMode {
    /// Attach without disturbing the core.
    #[default]
    Attach,
    /// Attach and halt the core where it is.
    Halt,
    /// Reset the target and halt at the reset vector.
    ResetHalt,
}

/// An open session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionOpened {
    /// Handle for every later call.
    pub session: SessionHandle,
    /// The probe it runs on.
    pub probe: ProbeHandle,
    /// The chip.
    pub chip: ChipSummary,
    /// The firmware image, when one is loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageInfo>,
    /// Whether this call opened the session (false: it was already open and is shared).
    pub opened: bool,
}

/// The chip, in brief. chip.info has the detail.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ChipSummary {
    /// Chip name, such as "STM32F407VG", or the core name when the chip is unknown.
    pub name: String,
    /// The main core, such as "Cortex-M4F".
    pub core: String,
    /// Number of cores.
    pub cores: u8,
}

impl Method for SessionOpen {
    const NAME: &'static str = "session.open";
    const TIER: Tier = Tier::Observe;
    const SUMMARY: &'static str = "Attach to a target and open a session.";
    type Output = Reply<SessionOpened>;

    fn tier(&self) -> Tier {
        match self.connect {
            ConnectMode::Attach => Tier::Observe,
            ConnectMode::Halt | ConnectMode::ResetHalt => Tier::Control,
        }
    }
}

/// Close a session and release the probe. Breakpoints this server set are removed and the
/// core is left running unless `resume` is false. Other clients sharing the session lose it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionClose {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Resume the core before detaching, if it is halted.
    #[serde(default = "super::yes")]
    pub resume: bool,
}

/// A closed session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionClosed {
    /// The session that closed.
    pub session: SessionHandle,
}

method!(SessionClose => "session.close", Control, Reply<SessionClosed>, "Close a session and release the probe.");

/// List open sessions, with their probe, chip, state and connected clients.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionList {}

/// The open sessions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Sessions {
    /// Sessions, oldest first.
    pub sessions: Vec<SessionInfo>,
}

/// One open session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionInfo {
    /// The session.
    pub session: SessionHandle,
    /// Its probe.
    pub probe: ProbeHandle,
    /// Its chip.
    pub chip: ChipSummary,
    /// Its state.
    pub state: State,
    /// Clients using it, such as "claude-code (agent)".
    pub clients: Vec<String>,
}

method!(SessionList => "session.list", Observe, Reply<Sessions>, "List open sessions.", idempotent = true);

/// Where the target is and what the session holds: run state, PC as function and line,
/// halt reason, VTREF, the firmware image, breakpoints, RTT and who has control. Cheap; the
/// same state block also comes with every other answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionStatus {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
}

/// A session's status beyond the state block.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StatusDetail {
    /// The chip.
    pub chip: ChipSummary,
    /// The firmware image, when one is loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageInfo>,
    /// Breakpoints set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub breakpoints: Vec<BreakpointInfo>,
    /// RTT, when the control block has been found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt: Option<RttStatus>,
    /// Clients using the session.
    pub clients: Vec<String>,
}

/// RTT activity in brief.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RttStatus {
    /// Whether the RTT control block was found and is being read.
    pub attached: bool,
    /// While not attached, what RTT is waiting for, such as the firmware initializing it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
    /// Up (target to host) channels, by number.
    pub up_channels: Vec<RttChannel>,
    /// Down (host to target) channels, by number.
    pub down_channels: Vec<RttChannel>,
    /// Records in the server's log.
    pub records: u64,
    /// Cursor of the newest record, for rtt.read.
    pub cursor: u64,
}

/// One RTT channel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RttChannel {
    /// Channel number within its direction, as rtt.read's `ch:N` and rtt.send's `channel`
    /// take it.
    pub index: u8,
    /// The firmware's name for it, such as "Terminal".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// How its bytes are decoded, for up channels: "text", "defmt", "cbor", "cobs" or
    /// "hex".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Size of its ring buffer in bytes.
    pub size: u32,
    /// Bytes moved through it so far.
    pub bytes: u64,
    /// Times the buffer was found full, so the firmware may have dropped or waited.
    pub full: u64,
}

method!(SessionStatus => "session.status", Observe, Reply<StatusDetail>, "Run state, PC, halt reason, image, breakpoints, RTT.", idempotent = true);

/// Load a firmware ELF into the session for symbols, types and source lines, without
/// flashing it. The image is compared with flash, and every answer says if they differ.
/// To program it, call flash.program.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionLoadImage {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Path of the ELF file, absolute or relative to the server's working directory.
    pub path: String,
}

/// A firmware image.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImageInfo {
    /// Path it was loaded from.
    pub path: String,
    /// A fingerprint of the file's contents, such as "fnv1a64:238542276b5c24af": tells
    /// builds apart, but is not a cryptographic hash.
    pub hash: String,
    /// Entry point.
    pub entry: Addr,
    /// Whether it has DWARF debug information (needed for lines, types and locals).
    pub debug_info: bool,
    /// Number of functions with symbols.
    pub functions: u32,
    /// Number of global and static variables with debug information.
    pub variables: u32,
    /// Bytes of loadable code and data.
    pub load_size: u64,
    /// Whether it matches what is in flash.
    pub status: ImageStatus,
}

method!(SessionLoadImage => "session.load_image", Observe, Reply<ImageInfo>, "Load an ELF for symbols and lines, without flashing.");
