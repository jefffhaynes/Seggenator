//! `confirm.*`: a person's go-ahead for calls that need one.
//!
//! A call that needs confirmation fails with `confirmation_required`, and the error's
//! details carry a confirmation handle and the exact words to show the person. Only a
//! client of kind "person" can grant it; MCP clients ask the person through elicitation.
//! The original caller then repeats its call with the handle in `_meta.confirmation`. A
//! grant covers one call, with the same parameters, within two minutes.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::handle::{ConfirmationHandle, SessionHandle};
use crate::method::method;
use crate::reply::Reply;
use crate::tier::Tier;

/// The `details` of a `confirmation_required` error.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConfirmationRequest {
    /// Handle to grant, then to pass back in `_meta.confirmation`.
    pub confirmation: ConfirmationHandle,
    /// The words to show the person, saying exactly what will change and what will become
    /// impossible.
    pub prompt: String,
    /// The method waiting.
    pub method: String,
    /// Its tier.
    pub tier: Tier,
    /// The session, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionHandle>,
    /// Seconds until the request expires.
    pub expires_in_s: u32,
}

/// Grant a pending confirmation. Only a person's client can call this; the answer to an
/// agent is policy_denied, whatever it says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmGrant {
    /// The confirmation, from the confirmation_required error.
    pub confirmation: ConfirmationHandle,
    /// Refuse instead of granting.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub refuse: bool,
}

/// A decided confirmation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConfirmDecision {
    /// The confirmation.
    pub confirmation: ConfirmationHandle,
    /// Whether it was granted.
    pub granted: bool,
    /// The call it covers.
    pub method: String,
    /// That call's parameters.
    pub params: Value,
}

method!(ConfirmGrant => "confirm.grant", Observe, Reply<ConfirmDecision>, "Grant or refuse a pending confirmation (people only).");

/// List confirmations waiting for a person.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmList {}

/// Pending confirmations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PendingConfirmations {
    /// Requests, oldest first.
    pub pending: Vec<ConfirmationRequest>,
}

method!(ConfirmList => "confirm.list", Observe, Reply<PendingConfirmations>, "List confirmations waiting for a person.", idempotent = true);
