//! `mem.*`: raw memory.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handle::SessionHandle;
use crate::method::method;
use crate::reply::{Reply, ResourceRef};
use crate::values::{Addr, Word};

/// Read target memory by address or symbol. Answers stay small: up to 1024 bytes come back
/// inline, and anything longer comes back as a resource to read in slices. Reads work
/// while the core runs where the target allows background access. Prefer var.inspect for
/// variables: it decodes types.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemRead {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Start address. Give this or `symbol`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<Addr>,
    /// A variable or function name whose address to start at, such as "g_rx_buffer".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Bytes to read, up to 65536. Defaults to the symbol's size, or 64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u32>,
    /// How to show the data.
    #[serde(default)]
    pub format: MemFormat,
}

/// How mem.read shows data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MemFormat {
    /// A hex dump: 16 bytes per line, address first, with ASCII beside.
    #[default]
    Dump,
    /// One hex string of all the bytes.
    Hex,
    /// 32-bit little-endian words.
    Words,
    /// Text: printable ASCII, with escapes for other bytes.
    Text,
}

/// Memory contents.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MemData {
    /// Address of the first byte.
    pub address: Addr,
    /// Bytes returned inline.
    pub length: u32,
    /// The memory region it is in, such as "SRAM1".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// The data as a dump, hex string or text, for formats "dump", "hex" and "text".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    /// The data as words, for format "words".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Vec<Word>>,
    /// Where to read the rest, when more was asked for than fits inline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<ResourceRef>,
}

method!(MemRead => "mem.read", Observe, Reply<MemData>, "Read memory by address or symbol, bounded.", idempotent = true);

/// Write target memory: bytes as hex, or 32-bit words. Writes to flash do not work this
/// way; use flash.program. Writes to registers the chip lists as irreversible, such as
/// option bytes, need a person's confirmation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemWrite {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Start address.
    pub address: Addr,
    /// Bytes as a hex string, such as "deadbeef". Give this or `words`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hex: Option<String>,
    /// 32-bit words, written little-endian. The address must be word-aligned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Vec<Word>>,
    /// Read back and compare after writing.
    #[serde(default = "super::yes")]
    pub verify: bool,
}

/// A completed write.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MemWritten {
    /// Address of the first byte.
    pub address: Addr,
    /// Bytes written.
    pub length: u32,
    /// Whether the data read back matched (absent when not verified).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
}

method!(MemWrite => "mem.write", Control, Reply<MemWritten>, "Write memory as hex bytes or words.", idempotent = true);
