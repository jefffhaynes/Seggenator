//! `resource.*`: reading `dseg://` resources outside MCP.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::method::method;
use crate::reply::{Reply, ResourceRef};

/// Read a slice of a `dseg://` resource that an earlier answer pointed to, such as the rest
/// of a large memory read or older RTT lines. MCP clients can read the same URIs as
/// resources.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceRead {
    /// The URI, such as "dseg://ses/7/mem/0x20000000?len=65536".
    pub uri: String,
}

/// A slice of a resource.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ResourceSlice {
    /// The URI read.
    pub uri: String,
    /// MIME type of `text`, such as "text/plain" or "application/json".
    pub mime_type: String,
    /// The content.
    pub text: String,
    /// The next slice, when there is more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<ResourceRef>,
}

method!(ResourceRead => "resource.read", Observe, Reply<ResourceSlice>, "Read a slice of a dseg:// resource.", idempotent = true);
