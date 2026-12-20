//! `sym.*`: the firmware image's symbols and source lines.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handle::SessionHandle;
use crate::method::method;
use crate::reply::Reply;
use crate::state::Location;

/// Look up symbols in the session's firmware image: by name ("pid_update", or a pattern
/// with * such as "motor_*"), by source line ("pid.c:88"), or by address ("0x08000412").
/// Answers with addresses, sizes, types and source locations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SymLookup {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// A name, pattern, file:line or address.
    pub query: String,
    /// Most matches to return, 1 to 100.
    #[serde(default = "twenty")]
    pub limit: u32,
}

fn twenty() -> u32 {
    20
}

/// Symbol matches.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Symbols {
    /// Matches, best first.
    pub matches: Vec<SymbolInfo>,
    /// Whether there were more than `limit`.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub truncated: bool,
}

/// One symbol.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SymbolInfo {
    /// Name.
    pub name: String,
    /// "function", "variable", "line" or "label".
    pub kind: String,
    /// Address, and source file and line when known.
    pub location: Location,
    /// Size in bytes, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Type, for variables.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
}

method!(SymLookup => "sym.lookup", Observe, Reply<Symbols>, "Find symbols by name, pattern, file:line or address.", idempotent = true);
