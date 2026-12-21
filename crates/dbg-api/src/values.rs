//! Scalar value types shared by many methods: addresses, register words and durations.

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A target address.
///
/// Serialized as a hex string with at least eight digits, such as `"0x20000000"`, so that
/// people and agents read addresses the way datasheets print them. Accepted as a hex
/// string, a decimal string or a JSON integer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Addr(pub u64);

impl fmt::Display for Addr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#010x}", self.0)
    }
}

impl From<u64> for Addr {
    fn from(value: u64) -> Self {
        Addr(value)
    }
}

impl From<u32> for Addr {
    fn from(value: u32) -> Self {
        Addr(u64::from(value))
    }
}

impl Serialize for Addr {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Addr {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(IntVisitor("an address such as \"0x20000000\""))
            .map(Addr)
    }
}

impl JsonSchema for Addr {
    fn schema_name() -> Cow<'static, str> {
        "Addr".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "An address: a hex string such as \"0x20000000\", or an integer.",
            "anyOf": [
                {"type": "string", "pattern": "^(0[xX][0-9a-fA-F]+|[0-9]+)$"},
                {"type": "integer", "minimum": 0}
            ]
        })
    }
}

/// A 32-bit register or memory word.
///
/// Serialized as an eight-digit hex string such as `"0x02000000"`. Accepted as a hex
/// string, a decimal string or a JSON integer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Word(pub u32);

impl fmt::Display for Word {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#010x}", self.0)
    }
}

impl From<u32> for Word {
    fn from(value: u32) -> Self {
        Word(value)
    }
}

impl Serialize for Word {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Word {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = d.deserialize_any(IntVisitor("a 32-bit value such as \"0x02000000\""))?;
        u32::try_from(v)
            .map(Word)
            .map_err(|_| de::Error::custom(format!("{v:#x} does not fit in 32 bits")))
    }
}

impl JsonSchema for Word {
    fn schema_name() -> Cow<'static, str> {
        "Word".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A 32-bit value: a hex string such as \"0x02000000\", or an integer.",
            "anyOf": [
                {"type": "string", "pattern": "^(0[xX][0-9a-fA-F]{1,8}|[0-9]+)$"},
                {"type": "integer", "minimum": 0, "maximum": 4294967295u64}
            ]
        })
    }
}

/// A core register's value: 32 bits on Cortex-M cores and RV32 harts, 64 bits on RV64
/// harts.
///
/// Serialized as a hex string with at least eight digits, such as `"0x20000400"`. Accepted
/// as a hex string, a decimal string or a JSON integer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RegValue(pub u64);

impl fmt::Display for RegValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#010x}", self.0)
    }
}

impl From<u32> for RegValue {
    fn from(value: u32) -> Self {
        RegValue(u64::from(value))
    }
}

impl From<u64> for RegValue {
    fn from(value: u64) -> Self {
        RegValue(value)
    }
}

impl Serialize for RegValue {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for RegValue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(IntVisitor("a register value such as \"0x20000400\""))
            .map(RegValue)
    }
}

impl JsonSchema for RegValue {
    fn schema_name() -> Cow<'static, str> {
        "RegValue".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A register value, 32 bits wide (64 on RV64 harts): a hex string such as \"0x20000400\", or an integer.",
            "anyOf": [
                {"type": "string", "pattern": "^(0[xX][0-9a-fA-F]{1,16}|[0-9]+)$"},
                {"type": "integer", "minimum": 0}
            ]
        })
    }
}

/// Parses an unsigned integer written as `0x…` hex or as decimal.
pub fn parse_int(text: &str) -> Option<u64> {
    let t = text.trim().replace('_', "");
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        t.parse().ok()
    }
}

struct IntVisitor(&'static str);

impl Visitor<'_> for IntVisitor {
    type Value = u64;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<u64, E> {
        Ok(v)
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<u64, E> {
        u64::try_from(v).map_err(|_| E::custom(format!("{v} is negative; expected {}", self.0)))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<u64, E> {
        if v >= 0.0 && v.fract() == 0.0 && v < 18_446_744_073_709_551_616.0 {
            Ok(v as u64)
        } else {
            Err(E::custom(format!(
                "{v} is not a whole number; expected {}",
                self.0
            )))
        }
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<u64, E> {
        parse_int(v).ok_or_else(|| E::custom(format!("{v:?} is not {}", self.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_read_hex_decimal_and_integers() {
        let a: Addr = serde_json::from_str("\"0x20000000\"").unwrap();
        assert_eq!(a, Addr(0x2000_0000));
        let b: Addr = serde_json::from_str("\"536870912\"").unwrap();
        assert_eq!(b, a);
        let c: Addr = serde_json::from_str("536870912").unwrap();
        assert_eq!(c, a);
        assert_eq!(serde_json::to_string(&a).unwrap(), "\"0x20000000\"");
        assert_eq!(
            serde_json::to_string(&Addr(0x10)).unwrap(),
            "\"0x00000010\""
        );
    }

    #[test]
    fn bad_addresses_say_what_was_expected() {
        let e = serde_json::from_str::<Addr>("\"main\"").unwrap_err();
        assert!(e.to_string().contains("is not an address"), "{e}");
        let e = serde_json::from_str::<Word>("\"0x100000000\"").unwrap_err();
        assert!(e.to_string().contains("does not fit in 32 bits"), "{e}");
    }
}
