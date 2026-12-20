//! Binary channels: raw hex, and COBS-framed packets that may carry CBOR.

use serde_json::Value;

use super::{Decoder, Format, cbor};
use crate::record::{Kind, Level, Record, hex, hex_spaced};

/// Bytes per record of raw binary data.
const HEX_RECORD_LEN: usize = 32;

/// Largest COBS frame accepted; longer runs without a delimiter are dropped.
const MAX_FRAME: usize = 64 * 1024;

/// Shows raw bytes as hex, up to 32 bytes per record.
#[derive(Debug, Default)]
pub struct HexDecoder;

impl Decoder for HexDecoder {
    fn feed(&mut self, bytes: &[u8], now_us: u64, out: &mut Vec<Record>) {
        for chunk in bytes.chunks(HEX_RECORD_LEN) {
            let mut r = Record::new(Kind::Binary, now_us, hex_spaced(chunk));
            r.data = Some(hex(chunk));
            out.push(r);
        }
    }

    fn format(&self) -> Format {
        Format::Hex
    }
}

/// Decodes COBS (Consistent Overhead Byte Stuffing) data; `None` if it is malformed.
pub fn cobs_decode(frame: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(frame.len());
    let mut i = 0;
    while i < frame.len() {
        let code = frame[i] as usize;
        if code == 0 {
            return None;
        }
        let end = i + code;
        if end > frame.len() {
            return None;
        }
        out.extend_from_slice(&frame[i + 1..end]);
        i = end;
        if code < 0xFF && i < frame.len() {
            out.push(0);
        }
    }
    Some(out)
}

/// Encodes bytes with COBS, without the trailing delimiter.
pub fn cobs_encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 254 + 2);
    let mut code_at = 0;
    out.push(0);
    let mut code = 1u8;
    for &b in data {
        if b == 0 {
            out[code_at] = code;
            code_at = out.len();
            out.push(0);
            code = 1;
        } else {
            out.push(b);
            code += 1;
            if code == 0xFF {
                out[code_at] = code;
                code_at = out.len();
                out.push(0);
                code = 1;
            }
        }
    }
    out[code_at] = code;
    out
}

/// Splits a stream into frames at zero bytes and decodes each with COBS. With CBOR enabled
/// each frame is then decoded as one CBOR item.
///
/// A CBOR map that looks like a log record is shown as one: `msg` or `message` becomes the
/// text, `level` or `lvl` the level, `module`, `mod` or `tag` the module, and `t`, `ts` or
/// `time` the target timestamp. Any other map is shown as compact JSON, and its numbers can
/// be plotted.
#[derive(Debug)]
pub struct CobsDecoder {
    frame: Vec<u8>,
    cbor: bool,
    overflow: bool,
}

impl CobsDecoder {
    /// A decoder for COBS frames, decoding CBOR inside them when `cbor` is set.
    pub fn new(cbor: bool) -> Self {
        Self {
            frame: Vec::new(),
            cbor,
            overflow: false,
        }
    }

    fn emit(&mut self, now_us: u64, out: &mut Vec<Record>) {
        let frame = std::mem::take(&mut self.frame);
        if std::mem::take(&mut self.overflow) {
            out.push(
                Record::new(
                    Kind::Binary,
                    now_us,
                    format!("dropped a frame longer than {MAX_FRAME} bytes"),
                )
                .with_level(Level::Warn),
            );
            return;
        }
        let Some(payload) = cobs_decode(&frame) else {
            let mut r = Record::new(
                Kind::Binary,
                now_us,
                format!("bad COBS frame: {}", hex_spaced(&frame)),
            )
            .with_level(Level::Warn);
            r.data = Some(hex(&frame));
            out.push(r);
            return;
        };
        if !self.cbor {
            let mut r = Record::new(Kind::Binary, now_us, hex_spaced(&payload));
            r.data = Some(hex(&payload));
            out.push(r);
            return;
        }
        match cbor::decode(&payload) {
            Ok(value) => out.push(cbor_record(value, now_us)),
            Err(e) => {
                let mut r = Record::new(
                    Kind::Binary,
                    now_us,
                    format!("bad CBOR frame ({e}): {}", hex_spaced(&payload)),
                )
                .with_level(Level::Warn);
                r.data = Some(hex(&payload));
                out.push(r);
            }
        }
    }
}

fn field<'v>(map: &'v serde_json::Map<String, Value>, names: &[&str]) -> Option<&'v Value> {
    names.iter().find_map(|n| map.get(*n))
}

fn as_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Turns a decoded CBOR value into a record, lifting log-like fields out of maps.
pub fn cbor_record(value: Value, now_us: u64) -> Record {
    let mut r = Record::new(Kind::Cbor, now_us, String::new());
    if let Value::Object(map) = &value {
        if let Some(msg) = field(map, &["msg", "message"]) {
            r.text = as_text(msg);
            r.level = field(map, &["level", "lvl"]).and_then(|v| match v {
                Value::String(s) => Level::parse_loose(s),
                // Numeric levels follow the order trace=0 .. error=4.
                Value::Number(n) => n
                    .as_u64()
                    .and_then(|n| Level::ALL.get(n as usize).copied()),
                _ => None,
            });
            r.module = field(map, &["module", "mod", "tag"]).map(as_text);
            r.target_time = field(map, &["t", "ts", "time"]).map(as_text);
        }
    }
    if r.text.is_empty() {
        r.text = value.to_string();
    }
    r.value = Some(value);
    r
}

impl Decoder for CobsDecoder {
    fn feed(&mut self, bytes: &[u8], now_us: u64, out: &mut Vec<Record>) {
        for &b in bytes {
            if b == 0 {
                if !self.frame.is_empty() || self.overflow {
                    self.emit(now_us, out);
                }
            } else if self.frame.len() < MAX_FRAME {
                self.frame.push(b);
            } else {
                self.overflow = true;
            }
        }
    }

    fn reset(&mut self) {
        self.frame.clear();
        self.overflow = false;
    }

    fn format(&self) -> Format {
        if self.cbor { Format::Cbor } else { Format::Cobs }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cobs_round_trips() {
        let cases: [&[u8]; 6] = [
            b"",
            b"\0",
            b"\0\0",
            b"\x11\x22\0\x33",
            b"\x11\x22\x33\x44",
            &[1u8; 600],
        ];
        for data in cases {
            let enc = cobs_encode(data);
            assert!(!enc.contains(&0), "{enc:?}");
            assert_eq!(cobs_decode(&enc).as_deref(), Some(data), "{data:?}");
        }
        assert_eq!(cobs_encode(b"\x11\x22\0\x33"), b"\x03\x11\x22\x02\x33");
        assert_eq!(cobs_decode(b"\x05\x11"), None);
    }

    #[test]
    fn frames_are_split_at_zeros_and_decoded() {
        let mut d = CobsDecoder::new(false);
        let mut out = Vec::new();
        let mut stream = cobs_encode(b"\x01\x00\x02");
        stream.push(0);
        d.feed(&stream[..2], 1, &mut out);
        assert!(out.is_empty());
        d.feed(&stream[2..], 2, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data.as_deref(), Some("010002"));
    }

    #[test]
    fn cbor_log_maps_become_log_lines() {
        // {"lvl": "warn", "tag": "pwr", "msg": "brownout", "t": 1200}
        let payload = [
            0xA4, 0x63, b'l', b'v', b'l', 0x64, b'w', b'a', b'r', b'n', 0x63, b't', b'a', b'g',
            0x63, b'p', b'w', b'r', 0x63, b'm', b's', b'g', 0x68, b'b', b'r', b'o', b'w', b'n',
            b'o', b'u', b't', 0x61, b't', 0x19, 0x04, 0xB0,
        ];
        let mut stream = cobs_encode(&payload);
        stream.push(0);
        let mut d = CobsDecoder::new(true);
        let mut out = Vec::new();
        d.feed(&stream, 5, &mut out);
        let r = &out[0];
        assert_eq!(r.kind, Kind::Cbor);
        assert_eq!(r.text, "brownout");
        assert_eq!(r.level, Some(Level::Warn));
        assert_eq!(r.module.as_deref(), Some("pwr"));
        assert_eq!(r.target_time.as_deref(), Some("1200"));
    }

    #[test]
    fn other_cbor_values_show_as_json() {
        let r = cbor_record(json!({"rpm": 1200, "temp": 36.5}), 0);
        assert_eq!(r.text, r#"{"rpm":1200,"temp":36.5}"#);
        assert_eq!(r.value, Some(json!({"rpm": 1200, "temp": 36.5})));
    }

    #[test]
    fn hex_records_are_bounded() {
        let mut out = Vec::new();
        HexDecoder.feed(&[0xAB; 70], 0, &mut out);
        assert_eq!(out.len(), 3);
        assert_eq!(out[2].data.as_deref(), Some("abababababab"));
    }
}
