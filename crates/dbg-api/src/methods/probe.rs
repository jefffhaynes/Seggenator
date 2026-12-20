//! `probe.*`: the debug probes plugged into this machine.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handle::{ProbeHandle, SessionHandle};
use crate::method::method;
use crate::reply::Reply;

/// List the debug probes plugged in, with their firmware, target voltage and any open
/// session. Start here: session.open needs a probe when more than one is plugged in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProbeList {}

/// The probes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Probes {
    /// Probes found, recognised debug probes first.
    pub probes: Vec<ProbeInfo>,
}

/// One debug probe.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProbeInfo {
    /// Handle to pass to session.open.
    pub probe: ProbeHandle,
    /// Product name, such as "probe-hs" or "Raspberry Pi Debug Probe".
    pub name: String,
    /// Serial number.
    pub serial: String,
    /// Protocol family, such as "probe-hs", "cmsis-dap", "st-link" or "j-link".
    pub kind: String,
    /// Probe firmware version, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<String>,
    /// Target reference voltage in volts. Near 0 means the target is unpowered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vtref_v: Option<f32>,
    /// What the probe can do: "swd", "jtag", "swo", "target_power", "probe_rtt".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    /// The session open on this probe, if any. Several clients may share it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Anything worth knowing, such as "in use by another program".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

method!(ProbeList => "probe.list", Observe, Reply<Probes>, "List plugged-in probes with VTREF and sessions.", idempotent = true);
