//! The shape every successful answer shares.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::state::State;

/// A successful answer: a plain summary, the method's own fields, the session's state,
/// and likely follow-up calls.
///
/// On the wire the method's fields sit beside `summary`, `state` and `next` in one object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "{T}Reply")]
pub struct Reply<T> {
    /// One or two plain sentences saying what happened, for people and agents alike.
    pub summary: String,
    /// The method's own result fields.
    #[serde(flatten)]
    pub data: T,
    /// Where the target is now: run state, PC as function and line, halt reason, VTREF.
    /// Present on every answer about a session, so a caller never spends a call asking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,
    /// Calls that would likely help next, most useful first. Callers may ignore them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next: Vec<Next>,
}

impl<T> Reply<T> {
    /// An answer with `summary` and `data`.
    pub fn new(summary: impl Into<String>, data: T) -> Self {
        Reply {
            summary: summary.into(),
            data,
            state: None,
            next: Vec::new(),
        }
    }

    /// Attaches the session state.
    pub fn with_state(mut self, state: impl Into<Option<State>>) -> Self {
        self.state = state.into();
        self
    }

    /// Adds a suggested follow-up call.
    pub fn next(mut self, next: Next) -> Self {
        self.next.push(next);
        self
    }
}

/// A suggested follow-up call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Next {
    /// The API method to call, such as "var.inspect".
    pub method: String,
    /// Parameters for it, ready to send.
    pub params: Value,
    /// Why this call would help, in a few words.
    pub why: String,
}

impl Next {
    /// A suggestion to call `method` with `params`, because `why`.
    pub fn new(method: impl Into<String>, params: Value, why: impl Into<String>) -> Self {
        Next {
            method: method.into(),
            params,
            why: why.into(),
        }
    }
}

/// A pointer to data too large to return inline, read in slices through its URI.
///
/// URIs use the `dseg://` scheme. MCP clients read them as resources; other clients pass
/// them to resource.read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResourceRef {
    /// Where to read the rest, such as "dseg://ses/7/mem/0x20000000?len=65536".
    pub uri: String,
    /// What is there, in a few words.
    pub description: String,
    /// Total size in bytes or lines, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}
