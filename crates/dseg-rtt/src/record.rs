//! What the log holds: decoded lines and the events around them, on one timeline.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Severity of a log line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Finest detail.
    Trace,
    /// Debugging detail.
    Debug,
    /// Normal operation.
    Info,
    /// Something unexpected that the firmware handled.
    Warn,
    /// A failure.
    Error,
}

impl Level {
    /// Every level, lowest first.
    pub const ALL: [Level; 5] = [
        Level::Trace,
        Level::Debug,
        Level::Info,
        Level::Warn,
        Level::Error,
    ];

    /// Lower-case name: `trace` to `error`.
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Trace => "trace",
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }

    /// Three-letter tag for terminal output: `TRC` to `ERR`.
    pub fn tag(self) -> &'static str {
        match self {
            Level::Trace => "TRC",
            Level::Debug => "DBG",
            Level::Info => "INF",
            Level::Warn => "WRN",
            Level::Error => "ERR",
        }
    }

    /// Parses the level names and abbreviations firmware commonly prints, in any case:
    /// `error`, `err`, `e`, `fatal`, `crit`, `warning`, `wrn`, `notice`, `inf`, `dbg`,
    /// `verbose`, `trc` and so on.
    pub fn parse_loose(s: &str) -> Option<Level> {
        Some(match s.to_ascii_lowercase().as_str() {
            "error" | "err" | "e" | "fatal" | "f" | "crit" | "critical" | "crt" | "alert"
            | "emerg" | "panic" => Level::Error,
            "warn" | "warning" | "wrn" | "w" => Level::Warn,
            "info" | "inf" | "i" | "notice" | "note" | "n" => Level::Info,
            "debug" | "dbg" | "d" => Level::Debug,
            "trace" | "trc" | "t" | "verbose" | "vrb" | "v" => Level::Trace,
            _ => return None,
        })
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Level {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Level::parse_loose(s)
            .ok_or_else(|| format!("unknown level '{s}': use trace, debug, info, warn or error"))
    }
}

/// What a record is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A text line from an up channel.
    #[default]
    Text,
    /// A decoded defmt frame.
    Defmt,
    /// Binary data, shown as hex.
    Binary,
    /// A decoded CBOR value.
    Cbor,
    /// Bytes written to a down channel, by a person or an agent.
    Sent,
    /// A marker someone dropped on the timeline.
    Marker,
    /// A break in the data: a reset, a reflash, a lost connection or a full buffer.
    Gap,
    /// A trigger fired.
    Trigger,
    /// Something else that happened: attach, detach, halt, reset.
    Event,
}

impl Kind {
    /// Every kind.
    pub const ALL: [Kind; 9] = [
        Kind::Text,
        Kind::Defmt,
        Kind::Binary,
        Kind::Cbor,
        Kind::Sent,
        Kind::Marker,
        Kind::Gap,
        Kind::Trigger,
        Kind::Event,
    ];

    /// Lower-case name.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Defmt => "defmt",
            Kind::Binary => "binary",
            Kind::Cbor => "cbor",
            Kind::Sent => "sent",
            Kind::Marker => "marker",
            Kind::Gap => "gap",
            Kind::Trigger => "trigger",
            Kind::Event => "event",
        }
    }

    /// Whether the record is data from the target, as opposed to something on the timeline
    /// around it.
    pub fn is_data(self) -> bool {
        matches!(self, Kind::Text | Kind::Defmt | Kind::Binary | Kind::Cbor)
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Kind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let lower = s.to_ascii_lowercase();
        Kind::ALL
            .into_iter()
            .find(|k| k.as_str() == lower)
            .ok_or_else(|| {
                format!(
                    "unknown kind '{s}': use {}",
                    Kind::ALL.map(Kind::as_str).join(", ")
                )
            })
    }
}

/// One entry on the timeline.
///
/// `seq` increases by one for every record in a log, across all channels and events, so a
/// single cursor resumes a reader without missing or repeating anything. `channel_seq`
/// counts the records of one channel.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// Position in the log.
    pub seq: u64,
    /// Host time when the data arrived, in microseconds since the Unix epoch.
    pub host_time_us: u64,
    /// What the record is.
    pub kind: Kind,
    /// The up channel the data came from, or the down channel it went to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    /// Position among the records of `channel`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_seq: Option<u64>,
    /// Severity, when the format carries one or the line names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    /// Module, tag or subsystem, when the format carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// The line as plain text, without colour codes.
    pub text: String,
    /// The line with its original ANSI colour codes, when it had any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub styled: Option<String>,
    /// The target's own timestamp, as the format gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_time: Option<String>,
    /// SEGGER virtual terminal (0 to 15) on a channel that switches terminals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<u8>,
    /// The line had no newline yet when it was flushed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// Raw bytes of a binary record, as hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    /// Structured value of a CBOR record, or extra detail of an event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    /// Source location of the log statement, as `file:line`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// Which target the record came from, when several are merged into one timeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl Record {
    /// A record of the given kind and text; the log fills in `seq` and `channel_seq`.
    pub fn new(kind: Kind, host_time_us: u64, text: impl Into<String>) -> Self {
        Self {
            kind,
            host_time_us,
            text: text.into(),
            ..Self::default()
        }
    }

    /// Sets the channel.
    pub fn on_channel(mut self, channel: u8) -> Self {
        self.channel = Some(channel);
        self
    }

    /// Sets the level.
    pub fn with_level(mut self, level: Level) -> Self {
        self.level = Some(level);
        self
    }

    /// Approximate size of the record as JSON, for keeping answers within a byte budget.
    pub fn approx_json_len(&self) -> usize {
        let opt = |s: &Option<String>| s.as_ref().map_or(0, |s| s.len() + 16);
        96 + self.text.len()
            + opt(&self.module)
            + opt(&self.target_time)
            + opt(&self.data)
            + opt(&self.location)
            + opt(&self.source)
            + self.styled.as_ref().map_or(0, |s| s.len() + 12)
            + self.value.as_ref().map_or(0, |v| v.to_string().len() + 10)
    }
}

/// Formats bytes as lower-case hex separated by spaces.
pub fn hex_spaced(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Formats bytes as lower-case hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Formats a host timestamp as local wall-clock time with microseconds.
pub fn local_time(us: u64) -> String {
    chrono::DateTime::from_timestamp_micros(us as i64)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%H:%M:%S%.6f")
                .to_string()
        })
        .unwrap_or_else(|| us.to_string())
}

/// Formats a host timestamp as local wall-clock time to the second, for sentences.
pub fn local_time_short(us: u64) -> String {
    chrono::DateTime::from_timestamp_micros(us as i64)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| us.to_string())
}

/// Formats a host timestamp as RFC 3339 in UTC.
pub fn utc_time(us: u64) -> String {
    chrono::DateTime::from_timestamp_micros(us as i64)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Micros, true))
        .unwrap_or_else(|| us.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_serialize_compactly() {
        let r = Record::new(Kind::Text, 1_000, "hello")
            .on_channel(1)
            .with_level(Level::Warn);
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(
            json,
            r#"{"seq":0,"host_time_us":1000,"kind":"text","channel":1,"level":"warn","text":"hello"}"#
        );
        let back: Record = serde_json::from_str(&json).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn levels_parse_loosely_and_order() {
        assert_eq!(Level::parse_loose("WRN"), Some(Level::Warn));
        assert_eq!(Level::parse_loose("Fatal"), Some(Level::Error));
        assert_eq!(Level::parse_loose("notice"), Some(Level::Info));
        assert_eq!(Level::parse_loose("bogus"), None);
        assert!(Level::Error > Level::Warn && Level::Trace < Level::Debug);
    }

    #[test]
    fn hex_helpers() {
        assert_eq!(hex_spaced(&[0, 0xab, 0x10]), "00 ab 10");
        assert_eq!(hex(&[0xde, 0xad]), "dead");
    }
}
