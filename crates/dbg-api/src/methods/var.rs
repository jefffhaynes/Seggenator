//! `var.*`: variables by name, decoded with their types.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::handle::SessionHandle;
use crate::method::method;
use crate::reply::Reply;
use crate::values::Addr;

/// Evaluate a variable expression and decode it with its type: globals, statics, and the
/// arguments and locals of a halted frame. Expressions take C forms: "g_motor.state",
/// "ctrl->ki", "buf[3]", "*ptr", "&g_config", "file.c::counter" for a static. Structs come
/// back as objects, arrays as lists (bounded), enums by name, pointers as addresses. Works
/// while the core runs for globals, where the target allows background reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VarInspect {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Core index from chip.info. Defaults to 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<u8>,
    /// The expression.
    pub expression: String,
    /// Stack frame for locals, from core.backtrace. 0 is the innermost.
    #[serde(default)]
    pub frame: u32,
    /// How deep to expand nested structs and pointers, 0 to 8.
    #[serde(default = "three")]
    pub max_depth: u8,
    /// Most array elements to show, 1 to 256.
    #[serde(default = "sixteen")]
    pub max_elements: u32,
}

fn three() -> u8 {
    3
}

fn sixteen() -> u32 {
    16
}

/// A decoded value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Inspected {
    /// The expression, as evaluated.
    pub expression: String,
    /// Its type, such as "struct pid_ctrl" or "uint32_t[8]".
    #[serde(rename = "type")]
    pub type_name: String,
    /// The value, decoded.
    pub value: Value,
    /// Where it lives in memory, when it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<Addr>,
    /// Size in bytes.
    pub size: u64,
    /// Whether arrays or nesting were cut short by max_elements or max_depth.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub truncated: bool,
    /// Anything to be careful of, such as "read while running; fields may be from
    /// different moments".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

method!(VarInspect => "var.inspect", Observe, Reply<Inspected>, "Evaluate a variable expression with types.", idempotent = true);

/// Write a variable by name, checked against its type: numbers in range, enums by name or
/// number, booleans. Works on globals while running, and on locals of a halted frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VarSet {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Core index from chip.info. Defaults to 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<u8>,
    /// The variable expression, such as "g_config.gain" or "ctrl->ki".
    pub expression: String,
    /// The new value.
    pub value: Value,
    /// Stack frame for locals. 0 is the innermost.
    #[serde(default)]
    pub frame: u32,
}

/// A variable write.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VarWritten {
    /// The expression.
    pub expression: String,
    /// Its type.
    #[serde(rename = "type")]
    pub type_name: String,
    /// Value before.
    pub old: Value,
    /// Value now, read back.
    pub new: Value,
}

method!(VarSet => "var.set", Control, Reply<VarWritten>, "Write a variable by name, type-checked.", idempotent = true);
