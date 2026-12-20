//! `rtt.*`: the target's RTT log channels, recorded and decoded.
//!
//! The server reads RTT continuously once a session finds the control block, decodes each
//! up channel (text, defmt, tokenized or framed binary) and records every line with a host
//! timestamp. Every line, gap and marker has a sequence number, global across channels, so
//! one cursor resumes reading without missing or repeating anything.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handle::SessionHandle;
use crate::method::method;
use crate::reply::Reply;

/// One decoded RTT record: a log line, or a marker such as a gap where data was lost.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RttLine {
    /// Sequence number, global and increasing across all channels. Use it as a cursor.
    pub seq: u64,
    /// Sequence number within the channel.
    pub channel_seq: u64,
    /// Up channel number.
    pub channel: u8,
    /// Host time the line arrived, in microseconds since the Unix epoch.
    pub host_time_us: u64,
    /// The target's own timestamp, as the log format gives it, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_time: Option<String>,
    /// Log level: "trace", "debug", "info", "warn" or "error", when the format has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    /// Module or tag, when the format has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// The text, decoded.
    pub text: String,
    /// SEGGER virtual terminal number on channel 0, when not 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<u8>,
    /// "text", "defmt", "binary", "cbor", "marker" or "gap". A gap marks data lost to a
    /// reset, reflash, unplug or buffer overflow.
    pub kind: String,
}

/// Read RTT lines after a cursor. Without a cursor, returns the most recent lines. Bounded
/// by `max_lines` and `max_bytes`; `more` says whether lines remain, and `next_cursor`
/// resumes after the last line returned. With `wait_ms`, waits for new lines if none are
/// there yet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RttRead {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Only this up channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    /// Return lines after this sequence number: the `next_cursor` of the last read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
    /// A filter in the query syntax of rtt.query, such as "level>=warn module:motor".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// Most lines to return, 1 to 500.
    #[serde(default = "fifty")]
    pub max_lines: u32,
    /// Most bytes of text to return, 256 to 65536.
    #[serde(default = "four_kb")]
    pub max_bytes: u32,
    /// If there are no new lines, wait up to this long for one, in milliseconds.
    #[serde(default)]
    pub wait_ms: u32,
}

fn fifty() -> u32 {
    50
}

fn four_kb() -> u32 {
    4096
}

impl Default for RttRead {
    fn default() -> Self {
        RttRead {
            session: None,
            channel: None,
            cursor: None,
            filter: None,
            max_lines: fifty(),
            max_bytes: four_kb(),
            wait_ms: 0,
        }
    }
}

/// RTT lines.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RttLines {
    /// Lines, oldest first.
    pub lines: Vec<RttLine>,
    /// Pass as `cursor` to continue after the last line returned.
    pub next_cursor: u64,
    /// Whether more lines matched than were returned.
    pub more: bool,
}

method!(RttRead => "rtt.read", Observe, Reply<RttLines>, "Read decoded RTT lines after a cursor.", idempotent = true);

/// Search the RTT recording. The query joins terms with spaces, all of which must match:
/// "level>=warn", "module:motor", "channel:1", "/regex/", a plain word, "since:-10s",
/// "until:-2s", and "around:fault±2s" (or reset, halt) for lines near the last such event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RttQuery {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// The query.
    pub query: String,
    /// Most lines to return, 1 to 500.
    #[serde(default = "fifty")]
    pub limit: u32,
}

method!(RttQuery => "rtt.query", Observe, Reply<RttLines>, "Search RTT logs by level, module, regex, time or event.", idempotent = true);

/// Send input to the target on an RTT down channel, as text or hex bytes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RttSend {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Down channel.
    #[serde(default)]
    pub channel: u8,
    /// Text to send. Give this or `hex`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Bytes to send, as hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hex: Option<String>,
    /// Append a newline to `text`.
    #[serde(default = "super::yes")]
    pub newline: bool,
}

/// Bytes sent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RttSent {
    /// Bytes the target's buffer accepted.
    pub bytes: u32,
    /// Bytes that did not fit because the target's buffer was full.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dropped: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

method!(RttSend => "rtt.send", Control, Reply<RttSent>, "Send text or bytes on an RTT down channel.");

/// Summarize RTT activity per channel: line rates by level and notable changes, such as
/// "ERR lines went from 0 to 40 per second at 02:31:07". Cheaper than reading lines when
/// the question is what changed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RttSummary {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// How far back to look, such as "-60s" or "-10m".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
}

/// RTT activity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RttActivity {
    /// Per up channel.
    pub channels: Vec<RttChannelStats>,
    /// Notable changes, oldest first, in plain words.
    pub changes: Vec<String>,
    /// Cursor of the newest line.
    pub cursor: u64,
}

/// One channel's activity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RttChannelStats {
    /// Channel number.
    pub channel: u8,
    /// Channel name from the target, such as "Terminal" or "defmt".
    pub name: String,
    /// Decoder in use.
    pub decoder: String,
    /// Lines in the window.
    pub lines: u64,
    /// Lines by level, for formats with levels.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub by_level: std::collections::BTreeMap<String, u64>,
    /// Bytes lost to overflow in the window.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub dropped_bytes: u64,
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

method!(RttSummary => "rtt.summary", Observe, Reply<RttActivity>, "Per-channel RTT rates and notable changes.", idempotent = true);
