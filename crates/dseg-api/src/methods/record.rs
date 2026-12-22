//! `record.*`: the journal of every call.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::handle::SessionHandle;
use crate::method::method;
use crate::reply::Reply;
use crate::tier::Tier;

/// Search the journal: every call any client made, who made it, and what came back,
/// alongside resets, halts and faults. Use it to explain what happened, such as what was
/// done before the last reset, or to audit what an agent did.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordQuery {
    /// Only this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Only entries newer than this: relative such as "-30s" or "-5m", or a sequence
    /// number such as "#120".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// Only calls by this client name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// Only this method, or methods with this prefix such as "core.".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Only entries whose summary contains this text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Only calls that changed something (tier control and above).
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub changes_only: bool,
    /// Only calls that failed.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub errors_only: bool,
    /// Most entries to return, newest last, 1 to 200.
    #[serde(default = "twenty")]
    pub limit: u32,
}

fn twenty() -> u32 {
    20
}

/// Journal entries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Records {
    /// Entries, oldest first.
    pub entries: Vec<RecordEntry>,
    /// Whether older matching entries were left out.
    pub more: bool,
}

/// One journal entry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecordEntry {
    /// Sequence number.
    pub seq: u64,
    /// Host time, in microseconds since the Unix epoch.
    pub time_us: u64,
    /// Seconds before now.
    pub age_s: f64,
    /// Who: a client such as "claude-code (agent)", or "target" for events.
    pub actor: String,
    /// The method called, or the event kind such as "event.reset".
    pub method: String,
    /// The call's tier, for calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<Tier>,
    /// The session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Parameters, shortened.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub params: Value,
    /// "ok", "error" or "event".
    pub outcome: String,
    /// The answer's summary, or the error.
    pub summary: String,
}

method!(RecordQuery => "record.query", Observe, Reply<Records>, "Search the journal of calls and target events.", idempotent = true);
