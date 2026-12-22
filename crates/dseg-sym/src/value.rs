//! Decoding target bytes into JSON with their types, and encoding JSON back for writes.

use gimli::constants;
use serde_json::{Map, Number, Value};

use crate::error::{Error, Result};
use crate::eval::Loc;
use crate::index::Index;
use crate::types::{self, Shape, TyRef};
use crate::{Memory, Registers};

/// How much of a value to decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Levels of nested structs and arrays to expand; deeper ones read `"{...}"`.
    pub max_depth: u8,
    /// Array elements to show; the rest are counted in a final `"... N more"` element.
    pub max_elements: u32,
    /// Characters of text to read from `char` arrays and `char *` pointers.
    pub max_string: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_depth: 3,
            max_elements: 16,
            max_string: 80,
        }
    }
}

/// Bytes read ahead of decoding; larger values are read in parts as decoding needs them.
const PREFETCH: u64 = 1024;

/// A value's bytes: some read ahead, the rest read from target memory on demand.
pub(crate) struct Data {
    pub base: Option<u64>,
    pub bytes: Vec<u8>,
}

impl Data {
    /// Reads the start of a value from where it lives.
    pub fn fetch(
        mem: &mut dyn Memory,
        loc: &Loc,
        size: Option<u64>,
        regs: Option<&Registers>,
    ) -> std::result::Result<Data, String> {
        let size = size.unwrap_or(4);
        match loc {
            Loc::Memory(address) => {
                let n = size.min(PREFETCH) as usize;
                let mut bytes = vec![0; n];
                mem.read(*address, &mut bytes)?;
                Ok(Data {
                    base: Some(*address),
                    bytes,
                })
            }
            Loc::Register(r) => {
                let value = regs.and_then(|regs| regs.dwarf(*r)).ok_or_else(|| {
                    let arch = regs.map_or(Default::default(), |g| g.arch);
                    format!("{} is not known in this frame", arch.dwarf_name(*r))
                })?;
                let mut bytes = value.to_le_bytes().to_vec();
                bytes.resize(size.max(1) as usize, 0);
                Ok(Data { base: None, bytes })
            }
            Loc::Value(bytes) => {
                let mut bytes = bytes.clone();
                if bytes.len() < size as usize {
                    bytes.resize(size as usize, 0);
                }
                Ok(Data { base: None, bytes })
            }
            Loc::Unavailable(why) => Err(why.clone()),
        }
    }

    fn get(
        &self,
        mem: &mut dyn Memory,
        offset: u64,
        len: u64,
    ) -> std::result::Result<Vec<u8>, String> {
        let (start, end) = (offset as usize, (offset + len) as usize);
        if end <= self.bytes.len() {
            return Ok(self.bytes[start..end].to_vec());
        }
        let Some(base) = self.base else {
            return Err("past the end of the value".into());
        };
        let mut out = vec![0; len as usize];
        mem.read(base + offset, &mut out)?;
        Ok(out)
    }
}

fn le(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .take(8)
        .rev()
        .fold(0u64, |acc, b| (acc << 8) | u64::from(*b))
}

fn sign_extend(raw: u64, bits: u64) -> i64 {
    if bits == 0 || bits >= 64 {
        return raw as i64;
    }
    let shift = 64 - bits;
    ((raw << shift) as i64) >> shift
}

fn mask(bits: u64) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

fn is_signed(encoding: gimli::DwAte) -> bool {
    encoding == constants::DW_ATE_signed || encoding == constants::DW_ATE_signed_char
}

fn float(v: f64) -> Value {
    Number::from_f64(v).map_or_else(|| Value::String(v.to_string()), Value::Number)
}

/// Whether a type reads as text when pointed to or in an array: C's `char`.
pub(crate) fn is_text(index: &Index, ty: &TyRef) -> bool {
    matches!(
        types::shape(index, ty),
        Shape::Base {
            text: true,
            size: 1,
            ..
        }
    )
}

pub(crate) struct Decoder<'a> {
    pub index: &'a Index,
    pub mem: &'a mut dyn Memory,
    pub limits: Limits,
    pub truncated: bool,
}

impl Decoder<'_> {
    /// Decodes the value of type `ty` at `offset` into `data`.
    pub fn value(
        &mut self,
        ty: &TyRef,
        data: &Data,
        offset: u64,
        bits: Option<(u64, u64)>,
        depth: u8,
    ) -> Value {
        match self.try_value(ty, data, offset, bits, depth) {
            Ok(v) => v,
            Err(e) => Value::String(format!("<unreadable: {e}>")),
        }
    }

    fn scalar(
        &mut self,
        data: &Data,
        offset: u64,
        size: u64,
        bits: Option<(u64, u64)>,
    ) -> std::result::Result<(u64, u64), String> {
        match bits {
            Some((bit, width)) => {
                let n = (bit + width).div_ceil(8).max(1);
                let raw = le(&data.get(self.mem, offset, n)?);
                Ok(((raw >> bit) & mask(width), width))
            }
            None => {
                let n = size.clamp(1, 8);
                Ok((le(&data.get(self.mem, offset, n)?), n * 8))
            }
        }
    }

    fn try_value(
        &mut self,
        ty: &TyRef,
        data: &Data,
        offset: u64,
        bits: Option<(u64, u64)>,
        depth: u8,
    ) -> std::result::Result<Value, String> {
        let index = self.index;
        Ok(match types::shape(index, ty) {
            Shape::Void => Value::Null,
            Shape::Function => Value::String("<function>".into()),
            Shape::Base { encoding, size, .. } => {
                if size > 8 {
                    let bytes = data.get(self.mem, offset, size)?;
                    let hex: String = bytes.iter().rev().map(|b| format!("{b:02x}")).collect();
                    return Ok(Value::String(format!("0x{hex}")));
                }
                let (raw, width) = self.scalar(data, offset, size, bits)?;
                match encoding {
                    constants::DW_ATE_boolean => Value::Bool(raw != 0),
                    constants::DW_ATE_float if size == 4 => {
                        float(f64::from(f32::from_bits(raw as u32)))
                    }
                    constants::DW_ATE_float if size == 8 => float(f64::from_bits(raw)),
                    constants::DW_ATE_UTF => char::from_u32(raw as u32)
                        .map_or(Value::from(raw), |c| Value::String(c.to_string())),
                    e if is_signed(e) => Value::from(sign_extend(raw, width)),
                    _ => Value::from(raw),
                }
            }
            Shape::Enum {
                size,
                signed,
                enumerators,
            } => {
                let (raw, width) = self.scalar(data, offset, size, bits)?;
                let shown = if signed {
                    sign_extend(raw, width).to_string()
                } else {
                    raw.to_string()
                };
                let masked = raw & mask(size * 8);
                match enumerators.iter().find(|(_, v)| *v == masked) {
                    Some((name, _)) => Value::String(format!("{name} ({shown})")),
                    None => Value::String(format!("{shown} (not a named value)")),
                }
            }
            Shape::Pointer { target, size } => {
                let (raw, _) = self.scalar(data, offset, size, None)?;
                Value::String(self.pointer_text(&target, raw))
            }
            Shape::Struct {
                members, variants, ..
            } => {
                if depth >= self.limits.max_depth {
                    self.truncated = true;
                    return Ok(Value::String("{...}".into()));
                }
                let mut object = Map::new();
                for m in &members {
                    let v = self.value(&m.ty, data, offset + m.offset, m.bits, depth + 1);
                    match (&m.name, v) {
                        (None, Value::Object(inner)) => object.extend(inner),
                        (Some(name), v) => {
                            object.insert(name.clone(), v);
                        }
                        (None, _) => {}
                    }
                }
                if let Some(variants) = variants {
                    let discriminant = match &variants.discriminant {
                        Some(d) => {
                            let size = types::size(index, &d.ty).unwrap_or(4);
                            Some(self.scalar(data, offset + d.offset, size, d.bits)?.0)
                        }
                        None => None,
                    };
                    let chosen = variants
                        .variants
                        .iter()
                        .find(|(v, _)| v.is_some() && *v == discriminant)
                        .or_else(|| variants.variants.iter().find(|(v, _)| v.is_none()));
                    if let Some((_, m)) = chosen {
                        let name = m.name.clone().unwrap_or_else(|| "variant".into());
                        let inner = self.value(&m.ty, data, offset + m.offset, m.bits, depth + 1);
                        let inner = match inner {
                            Value::Object(o) if o.is_empty() => return Ok(Value::String(name)),
                            other => other,
                        };
                        object.insert(name, inner);
                    }
                }
                Value::Object(object)
            }
            Shape::Array { element, count } => {
                let Some(count) = count else {
                    return Ok(Value::String("<array of unknown length>".into()));
                };
                if is_text(index, &element) {
                    let n = count.min(u64::from(self.limits.max_string));
                    let bytes = data.get(self.mem, offset, n)?;
                    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
                    let mut text = String::from_utf8_lossy(&bytes[..end]).into_owned();
                    if end == bytes.len() && count > n {
                        self.truncated = true;
                        text.push_str("...");
                    }
                    return Ok(Value::String(text));
                }
                if depth >= self.limits.max_depth {
                    self.truncated = true;
                    return Ok(Value::String("[...]".into()));
                }
                let element_size = types::size(index, &element).unwrap_or(0);
                let shown = count.min(u64::from(self.limits.max_elements));
                let mut items = Vec::with_capacity(shown as usize + 1);
                for i in 0..shown {
                    items.push(self.value(
                        &element,
                        data,
                        offset + i * element_size,
                        None,
                        depth + 1,
                    ));
                }
                if count > shown {
                    self.truncated = true;
                    items.push(Value::String(format!("... {} more", count - shown)));
                }
                Value::Array(items)
            }
        })
    }

    /// A pointer as `0x20000004 <g_motor+4>`, or with the text it points to.
    pub fn pointer_text(&mut self, target: &TyRef, address: u64) -> String {
        if address == 0 {
            return "0x00000000 (NULL)".into();
        }
        let hex = format!("{address:#010x}");
        if is_text(self.index, target) {
            let n = self.limits.max_string as usize;
            let mut buf = vec![0u8; n];
            // Read what is readable; text near the end of memory is shorter.
            let mut got = n;
            while got > 0 && self.mem.read(address, &mut buf[..got]).is_err() {
                got /= 2;
            }
            if got > 0 {
                let end = buf[..got].iter().position(|b| *b == 0).unwrap_or(got);
                let text = String::from_utf8_lossy(&buf[..end]);
                let more = if end == got { "..." } else { "" };
                return format!("{hex} \"{text}{more}\"");
            }
        }
        match self.index.symbolize(address) {
            Some(symbol) => format!("{hex} <{symbol}>"),
            None => hex,
        }
    }
}

fn parse_integer(value: &Value) -> Option<i128> {
    match value {
        Value::Number(n) => n
            .as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from))
            .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i128)),
        Value::String(s) => {
            let s = s.trim().replace('_', "");
            let (negative, digits) = match s.strip_prefix('-') {
                Some(rest) => (true, rest.to_owned()),
                None => (false, s.clone()),
            };
            let magnitude = if let Some(hex) = digits
                .strip_prefix("0x")
                .or_else(|| digits.strip_prefix("0X"))
            {
                i128::from_str_radix(hex, 16).ok()?
            } else if let Some(bin) = digits.strip_prefix("0b") {
                i128::from_str_radix(bin, 2).ok()?
            } else {
                digits.parse::<i128>().ok()?
            };
            Some(if negative { -magnitude } else { magnitude })
        }
        Value::Bool(b) => Some(i128::from(*b)),
        _ => None,
    }
}

/// Encodes `value` for a variable of type `ty`. For bitfields (`bits` set) the result is the
/// field's value in the low bits of 8 bytes; otherwise it is the type's size in bytes.
pub(crate) fn encode(
    index: &Index,
    ty: &TyRef,
    value: &Value,
    bits: Option<(u64, u64)>,
) -> Result<Vec<u8>> {
    let type_name = types::name(index, ty);
    let bytes_of = |raw: u64, size: u64| raw.to_le_bytes()[..size.clamp(1, 8) as usize].to_vec();
    let integer = |size: u64, signed: bool| -> Result<Vec<u8>> {
        let width = bits.map_or(size * 8, |(_, w)| w);
        let v = parse_integer(value).ok_or_else(|| {
            Error::type_error(format!("{type_name} takes an integer, not {value}"))
        })?;
        let (min, max) = if signed {
            (-(1i128 << (width - 1)), (1i128 << (width - 1)) - 1)
        } else {
            (0, (1i128 << width) - 1)
        };
        if v < min || v > max {
            return Err(Error::type_error(format!(
                "{v} does not fit {type_name}{}: it takes {min} to {max}",
                bits.map_or(String::new(), |(_, w)| format!(" ({w}-bit field)"))
            )));
        }
        let raw = (v as u64) & mask(width);
        Ok(if bits.is_some() {
            raw.to_le_bytes().to_vec()
        } else {
            bytes_of(raw, size)
        })
    };
    match types::shape(index, ty) {
        Shape::Base { encoding, size, .. } => match encoding {
            constants::DW_ATE_boolean => {
                let b = match value {
                    Value::Bool(b) => *b,
                    Value::String(s) if s.trim().eq_ignore_ascii_case("true") => true,
                    Value::String(s) if s.trim().eq_ignore_ascii_case("false") => false,
                    other => match parse_integer(other) {
                        Some(0) => false,
                        Some(1) => true,
                        _ => {
                            return Err(Error::type_error(format!(
                                "{type_name} takes true or false, not {other}"
                            )));
                        }
                    },
                };
                Ok(if bits.is_some() {
                    u64::from(b).to_le_bytes().to_vec()
                } else {
                    bytes_of(u64::from(b), size)
                })
            }
            constants::DW_ATE_float => {
                let f = match value {
                    Value::Number(n) => n.as_f64(),
                    Value::String(s) => s.trim().parse::<f64>().ok(),
                    _ => None,
                }
                .ok_or_else(|| {
                    Error::type_error(format!("{type_name} takes a number, not {value}"))
                })?;
                match size {
                    4 => Ok((f as f32).to_bits().to_le_bytes().to_vec()),
                    8 => Ok(f.to_bits().to_le_bytes().to_vec()),
                    _ => Err(Error::type_error(format!(
                        "cannot write {size}-byte floats"
                    ))),
                }
            }
            constants::DW_ATE_UTF => match value {
                Value::String(s) if s.chars().count() == 1 => {
                    Ok(bytes_of(u64::from(s.chars().next().unwrap_or('\0')), size))
                }
                other => integer(size, false).map_err(|_| {
                    Error::type_error(format!("{type_name} takes one character, not {other}"))
                }),
            },
            e => integer(size, is_signed(e)),
        },
        Shape::Enum {
            size,
            signed,
            enumerators,
        } => {
            if let Value::String(s) = value {
                let name = s.split(" (").next().unwrap_or(s).trim();
                if let Some((_, v)) = enumerators.iter().find(|(n, _)| n == name) {
                    return Ok(if bits.is_some() {
                        v.to_le_bytes().to_vec()
                    } else {
                        bytes_of(*v, size)
                    });
                }
                if parse_integer(value).is_none() {
                    let names: Vec<&str> = enumerators.iter().map(|(n, _)| n.as_str()).collect();
                    return Err(Error::type_error(format!(
                        "{name} is not a value of {type_name}; it takes {}",
                        names.join(", ")
                    )));
                }
            }
            integer(size, signed)
        }
        Shape::Pointer { size, .. } => {
            if matches!(value, Value::String(s) if s.trim() == "NULL") {
                return Ok(bytes_of(0, size));
            }
            integer(size, false)
        }
        Shape::Struct { .. } | Shape::Array { .. } => Err(Error::type_error(format!(
            "{type_name} is an aggregate; write its members or elements one at a time"
        ))),
        Shape::Void | Shape::Function => Err(Error::type_error(format!(
            "cannot write a value of type {type_name}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_parse_from_json() {
        assert_eq!(parse_integer(&Value::from(-5)), Some(-5));
        assert_eq!(parse_integer(&Value::from("0x1F")), Some(31));
        assert_eq!(parse_integer(&Value::from("-0x10")), Some(-16));
        assert_eq!(parse_integer(&Value::from(3.0)), Some(3));
        assert_eq!(parse_integer(&Value::from(3.5)), None);
        assert_eq!(parse_integer(&Value::from("x")), None);
    }

    #[test]
    fn sign_extension() {
        assert_eq!(sign_extend(0xFF, 8), -1);
        assert_eq!(sign_extend(0x7, 3), -1);
        assert_eq!(sign_extend(0x3, 3), 3);
    }
}
