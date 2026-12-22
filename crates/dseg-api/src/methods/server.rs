//! `server.*`: the debug server's own process.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handle::SessionHandle;
use crate::method::method;
use crate::reply::Reply;

/// Stop the debug server, such as after installing another version of it. Every dseg command
/// starts a new one when it needs it. Refused while a session is open or another client is
/// connected, unless a person forces it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServerStop {
    /// Stop even while sessions are open or other clients are connected. The sessions are
    /// closed and their targets run on. Only a person may ask for this.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub force: bool,
    /// Stop only a server that a dseg command started in the background, not one that a
    /// person started with options of their own.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub background_only: bool,
}

/// What stopping the server ends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ServerStopping {
    /// The sessions that are closed with it.
    pub sessions: Vec<SessionHandle>,
}

method!(ServerStop => "server.stop", Control, Reply<ServerStopping>, "Stop the debug server.", idempotent = true);
