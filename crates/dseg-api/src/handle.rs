//! Server-minted handles.
//!
//! Everything the API acts on is named by a handle that the server mints and the caller
//! passes back explicitly in each call. Handles are short, typed strings such as
//! `probe:hs-3F2A11`, `ses:7`, `job:42` or `bp:3`, so that a person reading a transcript
//! can tell what each one names. They are opaque: callers must not build them, only copy
//! them from earlier answers. Parsing is lenient where that costs nothing: `ses:7`, `"7"`
//! and `7` all name session 7.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A handle string could not be parsed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{text:?} is not a {kind} handle; expected something like {example:?}")]
pub struct HandleError {
    /// The text that was given.
    pub text: String,
    /// The kind of handle expected.
    pub kind: &'static str,
    /// An example of a valid handle.
    pub example: &'static str,
}

/// A debug probe, named by its serial number: `probe:hs-3F2A11`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProbeHandle(String);

impl ProbeHandle {
    /// Prefix of the string form.
    pub const PREFIX: &'static str = "probe:";

    /// Makes a handle from a probe's stable identifier, usually its serial number.
    pub fn new(id: impl Into<String>) -> Self {
        ProbeHandle(id.into())
    }

    /// The probe's identifier without the `probe:` prefix.
    pub fn id(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProbeHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", Self::PREFIX, self.0)
    }
}

impl FromStr for ProbeHandle {
    type Err = HandleError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let id = s.strip_prefix(Self::PREFIX).unwrap_or(s).trim();
        if id.is_empty() || id.chars().any(|c| c.is_whitespace() || c == '/') {
            return Err(HandleError {
                text: s.to_owned(),
                kind: "probe",
                example: "probe:hs-3F2A11",
            });
        }
        Ok(ProbeHandle(id.to_owned()))
    }
}

impl Serialize for ProbeHandle {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ProbeHandle {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(de::Error::custom)
    }
}

impl JsonSchema for ProbeHandle {
    fn schema_name() -> Cow<'static, str> {
        "ProbeHandle".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "A probe handle from probe.list, such as \"probe:hs-3F2A11\".",
            "examples": ["probe:hs-3F2A11"]
        })
    }
}

/// Visitor shared by the numeric handles: accepts `prefix:N`, `"N"` and `N`.
struct NumericHandleVisitor {
    prefix: &'static str,
    kind: &'static str,
    example: &'static str,
}

impl NumericHandleVisitor {
    fn parse(&self, s: &str) -> Result<u32, HandleError> {
        let digits = s.strip_prefix(self.prefix).unwrap_or(s).trim();
        digits.parse().map_err(|_| HandleError {
            text: s.to_owned(),
            kind: self.kind,
            example: self.example,
        })
    }
}

impl Visitor<'_> for NumericHandleVisitor {
    type Value = u32;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a {} handle such as {:?}", self.kind, self.example)
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<u32, E> {
        u32::try_from(v).map_err(|_| E::custom(format!("{v} is not a {} handle", self.kind)))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<u32, E> {
        u32::try_from(v).map_err(|_| E::custom(format!("{v} is not a {} handle", self.kind)))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<u32, E> {
        self.parse(v).map_err(E::custom)
    }
}

macro_rules! numeric_handle {
    ($(#[$doc:meta])* $name:ident, $prefix:literal, $kind:literal, $example:literal, $what:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub u32);

        impl $name {
            /// Prefix of the string form.
            pub const PREFIX: &'static str = $prefix;

            fn visitor() -> NumericHandleVisitor {
                NumericHandleVisitor { prefix: $prefix, kind: $kind, example: $example }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}{}", $prefix, self.0)
            }
        }

        impl FromStr for $name {
            type Err = HandleError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::visitor().parse(s).map($name)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                d.deserialize_any(Self::visitor()).map($name)
            }
        }

        impl JsonSchema for $name {
            fn schema_name() -> Cow<'static, str> {
                stringify!($name).into()
            }

            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                json_schema!({
                    "type": "string",
                    "pattern": concat!("^(", $prefix, ")?[0-9]+$"),
                    "description": $what,
                    "examples": [$example]
                })
            }
        }
    };
}

numeric_handle!(
    /// An open debug session on one target: `ses:7`.
    SessionHandle,
    "ses:",
    "session",
    "ses:7",
    "A session handle from session.open or session.list, such as \"ses:7\"."
);

numeric_handle!(
    /// A long-running operation such as flashing: `job:42`.
    JobHandle,
    "job:",
    "job",
    "job:42",
    "A job handle returned by a long operation such as flash.program, such as \"job:42\"."
);

numeric_handle!(
    /// A breakpoint in a session: `bp:3`.
    BreakpointHandle,
    "bp:",
    "breakpoint",
    "bp:3",
    "A breakpoint handle from breakpoint.set or breakpoint.list, such as \"bp:3\"."
);

numeric_handle!(
    /// A pending confirmation that a person must grant: `cfm:12`.
    ConfirmationHandle,
    "cfm:",
    "confirmation",
    "cfm:12",
    "A confirmation handle from a confirmation_required error, such as \"cfm:12\"."
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_handles_parse_leniently_and_print_with_prefix() {
        for text in ["\"ses:7\"", "\"7\"", "7"] {
            let h: SessionHandle = serde_json::from_str(text).unwrap();
            assert_eq!(h, SessionHandle(7));
        }
        assert_eq!(
            serde_json::to_string(&SessionHandle(7)).unwrap(),
            "\"ses:7\""
        );
        let e = serde_json::from_str::<SessionHandle>("\"job:7\"").unwrap_err();
        assert!(e.to_string().contains("not a session handle"), "{e}");
    }

    #[test]
    fn probe_handles_keep_the_serial() {
        let h: ProbeHandle = serde_json::from_str("\"probe:hs-3F2A11\"").unwrap();
        assert_eq!(h.id(), "hs-3F2A11");
        let bare: ProbeHandle = serde_json::from_str("\"hs-3F2A11\"").unwrap();
        assert_eq!(bare, h);
        assert_eq!(h.to_string(), "probe:hs-3F2A11");
    }
}
