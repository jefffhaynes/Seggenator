//! `dseg://` resource URIs.
//!
//! Large or browsable data is exposed as resources rather than returned inline. The forms:
//!
//! | URI | Content |
//! |-----|---------|
//! | `dseg://ses/7/status` | The session's status, as session.status returns it |
//! | `dseg://ses/7/chip` | The chip and memory map, as chip.info returns it |
//! | `dseg://ses/7/mem/0x20000000?len=4096` | A hex dump of memory |
//! | `dseg://ses/7/rtt?cursor=10412&channel=0` | RTT lines after a cursor |
//! | `dseg://ses/7/symbols?query=motor_*` | Symbols matching a query |
//! | `dseg://ses/7/record?since=-60s` | The session's journal |

use std::fmt;
use std::str::FromStr;

use crate::error::ApiError;
use crate::handle::SessionHandle;
use crate::values::{Addr, parse_int};

/// URI scheme.
pub const SCHEME: &str = "dseg://";

/// A parsed `dseg://` URI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceUri {
    /// The session's status.
    Status {
        /// Session.
        session: SessionHandle,
    },
    /// The chip and its memory map.
    Chip {
        /// Session.
        session: SessionHandle,
    },
    /// Memory.
    Memory {
        /// Session.
        session: SessionHandle,
        /// Start address.
        address: Addr,
        /// Length in bytes.
        len: u32,
    },
    /// RTT lines.
    Rtt {
        /// Session.
        session: SessionHandle,
        /// Lines after this sequence number.
        cursor: Option<u64>,
        /// Only this channel.
        channel: Option<u8>,
    },
    /// Symbols.
    Symbols {
        /// Session.
        session: SessionHandle,
        /// Query, as sym.lookup takes it.
        query: Option<String>,
    },
    /// The journal.
    Record {
        /// Session.
        session: SessionHandle,
        /// Window, as record.query takes it.
        since: Option<String>,
    },
}

impl ResourceUri {
    /// The session the resource belongs to.
    pub fn session(&self) -> SessionHandle {
        match self {
            ResourceUri::Status { session }
            | ResourceUri::Chip { session }
            | ResourceUri::Memory { session, .. }
            | ResourceUri::Rtt { session, .. }
            | ResourceUri::Symbols { session, .. }
            | ResourceUri::Record { session, .. } => *session,
        }
    }
}

impl fmt::Display for ResourceUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.session().0;
        match self {
            ResourceUri::Status { .. } => write!(f, "{SCHEME}ses/{s}/status"),
            ResourceUri::Chip { .. } => write!(f, "{SCHEME}ses/{s}/chip"),
            ResourceUri::Memory { address, len, .. } => {
                write!(f, "{SCHEME}ses/{s}/mem/{address}?len={len}")
            }
            ResourceUri::Rtt {
                cursor, channel, ..
            } => {
                write!(f, "{SCHEME}ses/{s}/rtt")?;
                let mut sep = '?';
                if let Some(c) = cursor {
                    write!(f, "{sep}cursor={c}")?;
                    sep = '&';
                }
                if let Some(ch) = channel {
                    write!(f, "{sep}channel={ch}")?;
                }
                Ok(())
            }
            ResourceUri::Symbols { query, .. } => {
                write!(f, "{SCHEME}ses/{s}/symbols")?;
                if let Some(q) = query {
                    write!(f, "?query={}", percent_encode(q))?;
                }
                Ok(())
            }
            ResourceUri::Record { since, .. } => {
                write!(f, "{SCHEME}ses/{s}/record")?;
                if let Some(since) = since {
                    write!(f, "?since={}", percent_encode(since))?;
                }
                Ok(())
            }
        }
    }
}

impl FromStr for ResourceUri {
    type Err = ApiError;

    fn from_str(uri: &str) -> Result<Self, Self::Err> {
        let bad = |why: &str| {
            ApiError::invalid_params(format!("{uri:?} is not a dseg:// resource URI: {why}."))
                .hint("Use a URI from an earlier answer's `more` field, or from the resource list.")
        };
        let rest = uri
            .strip_prefix(SCHEME)
            .ok_or_else(|| bad("it must start with dseg://"))?;
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let mut params = Vec::new();
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            params.push((k, percent_decode(v)));
        }
        let param = |name: &str| {
            params
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.clone())
        };
        let parts: Vec<&str> = path.split('/').collect();
        let ["ses", session, kind, tail @ ..] = parts.as_slice() else {
            return Err(bad("expected dseg://ses/<n>/<kind>"));
        };
        let session: SessionHandle = session.parse().map_err(|_| bad("bad session number"))?;
        let number = |name: &str| -> Result<Option<u64>, ApiError> {
            param(name)
                .map(|v| parse_int(&v).ok_or_else(|| bad(&format!("{name} must be a number"))))
                .transpose()
        };
        match (*kind, tail) {
            ("status", []) => Ok(ResourceUri::Status { session }),
            ("chip", []) => Ok(ResourceUri::Chip { session }),
            ("mem", [address]) => {
                let address = parse_int(address).ok_or_else(|| bad("bad address"))?;
                let len = number("len")?.unwrap_or(256);
                let len = u32::try_from(len).map_err(|_| bad("len is too large"))?;
                Ok(ResourceUri::Memory {
                    session,
                    address: Addr(address),
                    len,
                })
            }
            ("rtt", []) => Ok(ResourceUri::Rtt {
                session,
                cursor: number("cursor")?,
                channel: number("channel")?
                    .map(|c| u8::try_from(c).map_err(|_| bad("channel must be below 256")))
                    .transpose()?,
            }),
            ("symbols", []) => Ok(ResourceUri::Symbols {
                session,
                query: param("query"),
            }),
            ("record", []) => Ok(ResourceUri::Record {
                session,
                since: param("since"),
            }),
            _ => Err(bad("unknown resource kind")),
        }
    }
}

/// A resource template, for MCP's resources/templates/list.
#[derive(Clone, Copy, Debug)]
pub struct Template {
    /// RFC 6570 URI template.
    pub uri_template: &'static str,
    /// Short name.
    pub name: &'static str,
    /// What it holds.
    pub description: &'static str,
    /// MIME type of its content.
    pub mime_type: &'static str,
}

/// Every resource template.
pub const TEMPLATES: &[Template] = &[
    Template {
        uri_template: "dseg://ses/{session}/status",
        name: "session-status",
        description: "A session's run state, PC, image, breakpoints, RTT and clients.",
        mime_type: "application/json",
    },
    Template {
        uri_template: "dseg://ses/{session}/chip",
        name: "chip",
        description: "The chip's cores, memory map and debug features.",
        mime_type: "application/json",
    },
    Template {
        uri_template: "dseg://ses/{session}/mem/{address}{?len}",
        name: "memory",
        description: "A hex dump of target memory, up to 64 KiB per read.",
        mime_type: "text/plain",
    },
    Template {
        uri_template: "dseg://ses/{session}/rtt{?cursor,channel}",
        name: "rtt",
        description: "Decoded RTT lines after a cursor, as JSON lines.",
        mime_type: "application/json",
    },
    Template {
        uri_template: "dseg://ses/{session}/symbols{?query}",
        name: "symbols",
        description: "Symbols of the firmware image matching a name, pattern, file:line or address.",
        mime_type: "application/json",
    },
    Template {
        uri_template: "dseg://ses/{session}/record{?since}",
        name: "journal",
        description: "The session's journal of calls and target events.",
        mime_type: "application/json",
    },
];

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~*:".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| char::from(b).to_digit(16);
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                (Some(hi), Some(lo)) => {
                    out.push((hi * 16 + lo) as u8);
                    i += 3;
                }
                _ => {
                    out.push(b'%');
                    i += 1;
                }
            },
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_round_trip() {
        for uri in [
            "dseg://ses/7/status",
            "dseg://ses/7/chip",
            "dseg://ses/7/mem/0x20000000?len=65536",
            "dseg://ses/7/rtt?cursor=10412&channel=0",
            "dseg://ses/7/rtt",
            "dseg://ses/7/symbols?query=motor_*",
            "dseg://ses/7/record?since=-60s",
        ] {
            let parsed: ResourceUri = uri.parse().unwrap();
            assert_eq!(parsed.to_string(), uri);
        }
    }

    #[test]
    fn odd_characters_survive_encoding() {
        let uri = ResourceUri::Symbols {
            session: SessionHandle(1),
            query: Some("pid.c:88 & more%".into()),
        };
        let back: ResourceUri = uri.to_string().parse().unwrap();
        assert_eq!(back, uri);
    }

    #[test]
    fn bad_uris_explain_themselves() {
        let e = "dseg://ses/x/status".parse::<ResourceUri>().unwrap_err();
        assert!(e.message.contains("bad session number"), "{e}");
        let e = "http://example.com".parse::<ResourceUri>().unwrap_err();
        assert!(e.message.contains("must start with dseg://"), "{e}");
    }
}
