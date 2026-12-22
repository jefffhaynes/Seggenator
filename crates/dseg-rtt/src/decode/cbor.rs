//! A small CBOR (RFC 8949) decoder that produces JSON values.
//!
//! Byte strings become hex strings, tags are dropped in favour of the value they wrap, map
//! keys that are not text become their JSON text, and `undefined` becomes `null`.

use serde_json::{Map, Number, Value};

/// Why a CBOR item could not be decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CborError(pub String);

impl std::fmt::Display for CborError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Deepest nesting accepted, so a hostile frame cannot exhaust the stack.
const MAX_DEPTH: usize = 64;

/// Decodes one CBOR item that fills `bytes` exactly.
pub fn decode(bytes: &[u8]) -> Result<Value, CborError> {
    let mut r = Reader { bytes, at: 0 };
    let v = r.item(0)?;
    if r.at != bytes.len() {
        return Err(CborError(format!(
            "{} bytes left over after the item",
            bytes.len() - r.at
        )));
    }
    Ok(v)
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

enum Head {
    Value(u64),
    Indefinite,
}

impl Reader<'_> {
    fn eof(&self) -> CborError {
        CborError(format!("frame ends early at byte {}", self.at))
    }

    fn take(&mut self, n: usize) -> Result<&[u8], CborError> {
        let end = self.at.checked_add(n).ok_or_else(|| self.eof())?;
        let s = self.bytes.get(self.at..end).ok_or_else(|| self.eof())?;
        self.at = end;
        Ok(s)
    }

    fn byte(&mut self) -> Result<u8, CborError> {
        Ok(self.take(1)?[0])
    }

    fn uint(&mut self, n: usize) -> Result<u64, CborError> {
        Ok(self
            .take(n)?
            .iter()
            .fold(0u64, |acc, &b| (acc << 8) | u64::from(b)))
    }

    fn head(&mut self, info: u8) -> Result<Head, CborError> {
        Ok(match info {
            0..=23 => Head::Value(u64::from(info)),
            24 => Head::Value(self.uint(1)?),
            25 => Head::Value(self.uint(2)?),
            26 => Head::Value(self.uint(4)?),
            27 => Head::Value(self.uint(8)?),
            31 => Head::Indefinite,
            _ => return Err(CborError(format!("reserved additional info {info}"))),
        })
    }

    fn len(&self, n: u64) -> Result<usize, CborError> {
        usize::try_from(n)
            .ok()
            .filter(|&n| n <= self.bytes.len() - self.at)
            .ok_or_else(|| CborError(format!("length {n} is longer than the frame")))
    }

    fn at_break(&mut self) -> Result<bool, CborError> {
        if *self.bytes.get(self.at).ok_or_else(|| self.eof())? == 0xFF {
            self.at += 1;
            return Ok(true);
        }
        Ok(false)
    }

    fn chunks(&mut self, major: u8) -> Result<Vec<u8>, CborError> {
        let mut out = Vec::new();
        while !self.at_break()? {
            let b = self.byte()?;
            if b >> 5 != major {
                return Err(CborError(
                    "mixed chunk types in an indefinite string".into(),
                ));
            }
            match self.head(b & 0x1F)? {
                Head::Value(n) => {
                    let n = self.len(n)?;
                    out.extend_from_slice(self.take(n)?);
                }
                _ => return Err(CborError("nested indefinite string".into())),
            }
        }
        Ok(out)
    }

    fn item(&mut self, depth: usize) -> Result<Value, CborError> {
        if depth > MAX_DEPTH {
            return Err(CborError("nested too deeply".into()));
        }
        let b = self.byte()?;
        let major = b >> 5;
        let info = b & 0x1F;
        if major == 7 {
            return self.simple(info);
        }
        let head = self.head(info)?;
        match (major, head) {
            (0, Head::Value(n)) => Ok(Value::from(n)),
            (1, Head::Value(n)) => Ok(match i64::try_from(n) {
                Ok(n) => Value::from(-1 - n),
                Err(_) => Value::from(-1.0 - n as f64),
            }),
            (2, Head::Value(n)) => {
                let n = self.len(n)?;
                Ok(Value::String(crate::record::hex(self.take(n)?)))
            }
            (2, Head::Indefinite) => Ok(Value::String(crate::record::hex(&self.chunks(2)?))),
            (3, Head::Value(n)) => {
                let n = self.len(n)?;
                let s = self.take(n)?;
                Ok(Value::String(String::from_utf8_lossy(s).into_owned()))
            }
            (3, Head::Indefinite) => Ok(Value::String(
                String::from_utf8_lossy(&self.chunks(3)?).into_owned(),
            )),
            (4, Head::Value(n)) => {
                let n = self.len(n)?;
                let items = (0..n)
                    .map(|_| self.item(depth + 1))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Value::Array(items))
            }
            (4, Head::Indefinite) => {
                let mut items = Vec::new();
                while !self.at_break()? {
                    items.push(self.item(depth + 1)?);
                }
                Ok(Value::Array(items))
            }
            (5, Head::Value(n)) => {
                let n = self.len(n)?;
                let mut map = Map::new();
                for _ in 0..n {
                    let (k, v) = self.entry(depth)?;
                    map.insert(k, v);
                }
                Ok(Value::Object(map))
            }
            (5, Head::Indefinite) => {
                let mut map = Map::new();
                while !self.at_break()? {
                    let (k, v) = self.entry(depth)?;
                    map.insert(k, v);
                }
                Ok(Value::Object(map))
            }
            (6, Head::Value(_)) => self.item(depth + 1),
            (major, Head::Indefinite) => Err(CborError(format!(
                "major type {major} cannot have indefinite length"
            ))),
            (major, _) => Err(CborError(format!("unknown major type {major}"))),
        }
    }

    fn entry(&mut self, depth: usize) -> Result<(String, Value), CborError> {
        let key = match self.item(depth + 1)? {
            Value::String(s) => s,
            other => other.to_string(),
        };
        Ok((key, self.item(depth + 1)?))
    }

    fn simple(&mut self, info: u8) -> Result<Value, CborError> {
        let float = |f: f64| Number::from_f64(f).map_or(Value::Null, Value::Number);
        Ok(match info {
            20 => Value::Bool(false),
            21 => Value::Bool(true),
            22 | 23 => Value::Null,
            24 => {
                self.byte()?;
                Value::Null
            }
            25 => float(f16_to_f64(self.uint(2)? as u16)),
            26 => float(widen(f32::from_bits(self.uint(4)? as u32))),
            27 => float(f64::from_bits(self.uint(8)?)),
            31 => return Err(CborError("unexpected break".into())),
            0..=19 => Value::Null,
            _ => return Err(CborError(format!("reserved simple value {info}"))),
        })
    }
}

fn f16_to_f64(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from((h >> 10) & 0x1F);
    let frac = f64::from(h & 0x3FF);
    sign * match exp {
        0 => frac * 2f64.powi(-24),
        31 if frac == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1.0 + frac / 1024.0) * 2f64.powi(exp - 15),
    }
}

/// Widens a single-precision float to the double with the same shortest decimal form, so
/// that 11.9f32 reads as 11.9 rather than 11.899999618530273.
fn widen(f: f32) -> f64 {
    if f.is_finite() {
        f.to_string().parse().unwrap_or(f64::from(f))
    } else {
        f64::from(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn single_precision_floats_keep_their_short_form() {
        let bytes = [0xfa, 0x41, 0x3e, 0x66, 0x66];
        assert_eq!(decode(&bytes).unwrap(), json!(11.9));
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn decodes_rfc_8949_examples() {
        let cases = [
            ("00", json!(0)),
            ("1903e8", json!(1000)),
            ("3863", json!(-100)),
            ("f93c00", json!(1.0)),
            ("fa47c35000", json!(100000.0)),
            ("fb3ff199999999999a", json!(1.1)),
            ("f5", json!(true)),
            ("f6", json!(null)),
            ("4401020304", json!("01020304")),
            ("6449455446", json!("IETF")),
            ("83010203", json!([1, 2, 3])),
            ("a201020304", json!({"1": 2, "3": 4})),
            ("a26161016162820203", json!({"a": 1, "b": [2, 3]})),
            ("c11a514b67b0", json!(1363896240)),
            ("7f657374726561646d696e67ff", json!("streaming")),
            ("9f018202039f0405ffff", json!([1, [2, 3], [4, 5]])),
            ("bf61610161629f0203ffff", json!({"a": 1, "b": [2, 3]})),
        ];
        for (input, expected) in cases {
            assert_eq!(decode(&hex(input)).unwrap(), expected, "{input}");
        }
    }

    #[test]
    fn rejects_broken_frames() {
        for input in ["", "19", "83 01", "a1", "ff", "5f41", "0001"] {
            let bytes = hex(&input.replace(' ', ""));
            assert!(decode(&bytes).is_err(), "{input}");
        }
        // A length far beyond the frame does not allocate or panic.
        assert!(decode(&hex("9b00ffffffffffffff")).is_err());
    }

    #[test]
    fn deep_nesting_is_refused() {
        let bytes = vec![0x81; 1000];
        assert!(decode(&bytes).unwrap_err().0.contains("deeply"));
    }
}
