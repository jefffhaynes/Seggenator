//! `api.*` and `client.*`: what the server offers and who is calling.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::client::{ClientInfo, ClientKind};
use crate::method::method;
use crate::reply::Reply;
use crate::tier::Tier;

/// Describe the API: its version, every method with its tier, and what this client may do.
/// Call it first when unsure what exists; it is cheap.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApiDescribe {
    /// Only list methods in this namespace, such as "core" or "rtt".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
}

/// The API's description.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Description {
    /// Version of the API schema, semver.
    pub api_version: String,
    /// Server name and version.
    pub server: String,
    /// The server's program file was replaced since the server started: it runs an older
    /// build than the one installed.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub outdated: bool,
    /// The calling client, as the server sees it.
    pub client: ClientInfo,
    /// The methods, by name.
    pub methods: Vec<MethodSummary>,
    /// What each tier means and whether this client may call it without asking a person.
    pub tiers: Vec<TierPolicy>,
}

/// One method in a listing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MethodSummary {
    /// Wire name.
    pub name: String,
    /// Tier.
    pub tier: Tier,
    /// What it does, in one line.
    pub summary: String,
}

/// What a tier means for the calling client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TierPolicy {
    /// The tier.
    pub tier: Tier,
    /// What it covers.
    pub meaning: String,
    /// "allowed", "asks" (a person must confirm each call) or "denied".
    pub for_you: String,
}

method!(ApiDescribe => "api.describe", Observe, Reply<Description>, "Describe the API: version, methods, tiers.", idempotent = true);

/// Say who this connection belongs to. Socket clients send it first; until they do, the
/// server treats them as an agent named after the connection. Leases and confirmations
/// depend on the kind: a person can take control from an agent and grant confirmations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientHello {
    /// The client's name, such as "dseg-cli" or "vscode".
    pub name: String,
    /// What kind of client this is.
    pub kind: ClientKind,
    /// The client's version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// The client as registered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Hello {
    /// The client, with its server-assigned id.
    pub client: ClientInfo,
    /// Version of the API schema the server speaks.
    pub api_version: String,
}

method!(ClientHello => "client.hello", Observe, Reply<Hello>, "Identify this connection's client.", idempotent = true);
