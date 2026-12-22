//! `rtt.*`: the target's RTT log channels, recorded and decoded.
//!
//! The server reads RTT continuously once a session finds the control block, decodes each
//! up channel (text, defmt, tokenized or framed binary) and records every line with a host
//! timestamp. Every line, gap and marker has a sequence number, global across channels, so
//! one cursor resumes reading without missing or repeating anything.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::handle::SessionHandle;
use crate::method::method;
use crate::reply::Reply;

/// One RTT record: a decoded line or value from an up channel, or an entry on the timeline
/// around them, such as a gap where data was lost.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RttLine {
    /// Sequence number, global and increasing across all channels and events. Use it as a
    /// cursor.
    pub seq: u64,
    /// Host time the data arrived, in microseconds since the Unix epoch.
    pub host_time_us: u64,
    /// "text", "defmt", "binary" or "cbor" for data; "sent" for bytes written to a down
    /// channel; "marker", "gap", "trigger" or "event" for the timeline. A gap marks data
    /// lost to a reset, reflash, unplug or buffer overflow.
    pub kind: String,
    /// The up channel the data came from, or the down channel it went to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    /// Sequence number within the channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_seq: Option<u64>,
    /// Log level: "trace", "debug", "info", "warn" or "error", when the format has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    /// Module or tag, when the format has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// The text, decoded, without colour codes.
    pub text: String,
    /// The target's own timestamp, as the log format gives it, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_time: Option<String>,
    /// SEGGER virtual terminal number, on a channel that switches terminals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<u8>,
    /// The line had no newline yet when it was read.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub partial: bool,
    /// Raw bytes of a binary record, as hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    /// The structured value of a CBOR record, or details of an event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// Source location of the log statement, as "file:line", when the format has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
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
    /// Pass as `cursor` to continue after the last line returned. For rtt.query, when
    /// no later line matched, the cursor of the newest line in the log, so rtt.read can
    /// follow new output from there.
    pub next_cursor: u64,
    /// Whether more lines matched than were returned. For rtt.query, `more_after` says
    /// whether some of them come after the last line returned.
    pub more: bool,
    /// For rtt.query: whether lines after the last one returned also matched; read them
    /// by repeating the query with `cursor` set to `next_cursor`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more_after: bool,
    /// For rtt.query: how many lines matched in all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// Lines that were dropped from the server's memory before this read reached them;
    /// non-zero means the reader fell behind.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub missed: u64,
}

method!(RttRead => "rtt.read", Observe, Reply<RttLines>, "Read decoded RTT lines after a cursor.", idempotent = true);

/// Search the RTT recording. A query is terms separated by spaces, all of which must match;
/// "or" between two terms matches either, and a leading "-" negates a term. Terms:
/// "level>=warn" or "level:error"; "module:motor" (with * wildcards); "ch:1"; "kind:gap";
/// "/timeout|nack/i" for a regular expression; a plain word or "a phrase"; "since:-10s",
/// "until:-2s" or "last:30s" for time; "seq>=1200"; "before:fault,2s", "after:reset,500ms"
/// or "around:/panic/,1s" for lines near an anchor (fault, reset, gap, marker, trigger,
/// error, "seq=700", or a /regex/; "last-fault" for only the last one); "tail:20" for the
/// last 20. When not every match fits, the answer keeps the lines around an around:
/// anchor, the newest for tail: and before:, and otherwise the oldest; pass `cursor` to
/// page forward through the rest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RttQuery {
    /// The session. May be left out when exactly one session is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// The query.
    pub query: String,
    /// Only matches at or after this sequence number: the `next_cursor` of the previous
    /// page. Pages run oldest first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
    /// Most lines to return, 1 to 500.
    #[serde(default = "fifty")]
    pub limit: u32,
    /// Most bytes of text to return, 256 to 65536.
    #[serde(default = "four_kb")]
    pub max_bytes: u32,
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

/// RTT activity: rates, problems and what changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RttActivity {
    /// One or two plain sentences.
    pub headline: String,
    /// Seconds between the first and last record considered.
    pub duration_s: f64,
    /// Records considered.
    pub records: u64,
    /// Per up channel.
    pub channels: Vec<RttChannelStats>,
    /// Gaps, resets, markers and triggers, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<RttEvent>,
    /// Points where a level's rate stepped up or down, in plain words, biggest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    /// The most frequent warnings and errors, with numbers masked so repeats group.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_problems: Vec<RttMessage>,
    /// Messages first seen in the last quarter of the window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new_messages: Vec<RttMessage>,
    /// Cursor of the newest record, for rtt.read.
    pub cursor: u64,
}

/// One channel's activity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RttChannelStats {
    /// Up channel number.
    pub channel: u8,
    /// Channel name from the target, such as "Terminal" or "defmt".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Records in the window.
    pub records: u64,
    /// Records per second.
    pub rate_per_s: f64,
    /// Records by level, for formats with levels.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub by_level: std::collections::BTreeMap<String, u64>,
    /// The last record's text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
}

/// An entry on the timeline that is not data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RttEvent {
    /// Its sequence number.
    pub seq: u64,
    /// Local time.
    pub at: String,
    /// "gap", "marker", "trigger", "event" or "sent".
    pub kind: String,
    /// What happened.
    pub text: String,
}

/// A log message, with numbers masked so that repeats group together.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RttMessage {
    /// The message with numbers replaced by "#".
    pub template: String,
    /// One real instance.
    pub example: String,
    /// The highest level it was logged at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    /// How many times it appeared.
    pub count: u64,
    /// When it first appeared, local time.
    pub first_at: String,
    /// Sequence number of its first appearance, for rtt.read.
    pub first_seq: u64,
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

method!(RttSummary => "rtt.summary", Observe, Reply<RttActivity>, "Per-channel RTT rates and notable changes.", idempotent = true);
