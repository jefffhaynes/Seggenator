//! Who is calling.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What kind of client a connection belongs to. Leases and confirmations depend on it: a
/// person can take control from an agent, and only a person can grant a confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    /// An AI agent, through MCP, the CLI or an SDK.
    Agent,
    /// A person at an interactive terminal or in the app.
    Person,
    /// A program acting on its own, such as a CI runner or a GDB or DAP adapter.
    App,
}

impl fmt::Display for ClientKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ClientKind::Agent => "agent",
            ClientKind::Person => "person",
            ClientKind::App => "app",
        })
    }
}

/// A connected client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientInfo {
    /// Server-assigned id, unique while the server runs.
    pub id: u64,
    /// The client's name, such as "claude-code" or "dseg-cli".
    pub name: String,
    /// What kind of client it is.
    pub kind: ClientKind,
    /// The client's version, when it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl ClientInfo {
    /// A client with `id`, `name` and `kind`.
    pub fn new(id: u64, name: impl Into<String>, kind: ClientKind) -> Self {
        ClientInfo {
            id,
            name: name.into(),
            kind,
            version: None,
        }
    }

    /// The name shown to other clients, such as "claude-code (agent)".
    pub fn label(&self) -> String {
        format!("{} ({})", self.name, self.kind)
    }
}
