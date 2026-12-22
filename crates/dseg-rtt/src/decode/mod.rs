//! Turning channel bytes into records.
//!
//! Every up channel gets its own [`Decoder`]. [`Format::Auto`] picks one from the channel
//! name, the firmware image and, failing those, the first bytes that arrive.

pub mod binary;
pub mod cbor;
pub mod classify;
#[cfg(feature = "defmt")]
pub mod defmt;
pub mod text;

use std::fmt;
use std::str::FromStr;

use regex::Regex;

use crate::elf::Firmware;
use crate::record::{Kind, Level, Record};

/// How to decode a channel.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// Decide from the channel name, the firmware and the first bytes.
    #[default]
    Auto,
    /// Text lines.
    Text,
    /// Raw bytes as hex.
    Hex,
    /// COBS-framed packets, shown as hex.
    Cobs,
    /// COBS-framed CBOR values.
    Cbor,
    /// defmt frames.
    Defmt,
    /// Ignore the channel.
    Off,
}

impl Format {
    /// Lower-case name.
    pub fn as_str(self) -> &'static str {
        match self {
            Format::Auto => "auto",
            Format::Text => "text",
            Format::Hex => "hex",
            Format::Cobs => "cobs",
            Format::Cbor => "cbor",
            Format::Defmt => "defmt",
            Format::Off => "off",
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Format {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s.to_ascii_lowercase().as_str() {
            "auto" => Format::Auto,
            "text" | "log" | "ascii" | "utf8" => Format::Text,
            "hex" | "binary" | "bin" | "raw" => Format::Hex,
            "cobs" => Format::Cobs,
            "cbor" | "cobs+cbor" => Format::Cbor,
            "defmt" => Format::Defmt,
            "off" | "none" | "ignore" => Format::Off,
            _ => {
                return Err(format!(
                    "unknown format '{s}': use auto, text, hex, cobs, cbor, defmt or off"
                ));
            }
        })
    }
}

/// Turns the bytes of one channel into records.
pub trait Decoder: Send + fmt::Debug {
    /// Decodes bytes that arrived at `now_us`, appending complete records to `out`.
    fn feed(&mut self, bytes: &[u8], now_us: u64, out: &mut Vec<Record>);

    /// Called when a poll brings no new bytes, so a decoder can flush data that has waited
    /// long enough, such as a prompt without a newline.
    fn idle(&mut self, _now_us: u64, _out: &mut Vec<Record>) {}

    /// Flushes everything held back, at the end of a session.
    fn flush(&mut self, _now_us: u64, _out: &mut Vec<Record>) {}

    /// Forgets partial data, after the target resets.
    fn reset(&mut self) {}

    /// The format being decoded; [`Format::Auto`] until auto-detection decides.
    fn format(&self) -> Format;
}

/// What a decoder may use to decide and decode.
#[derive(Clone, Debug, Default)]
pub struct DecoderContext<'a> {
    /// Up-channel index.
    pub channel: usize,
    /// The name the firmware gave the channel.
    pub name: Option<&'a str>,
    /// The firmware image, for defmt.
    pub firmware: Option<&'a Firmware>,
    /// A custom line format for text channels; see [`text::TextDecoder::with_line_format`].
    pub line_format: Option<Regex>,
}

/// Creates the decoder for `format`.
pub fn decoder_for(format: Format, ctx: &DecoderContext<'_>) -> Result<Box<dyn Decoder>, String> {
    Ok(match format {
        Format::Auto => match resolve_by_name(ctx) {
            Some(f) => decoder_for(f, ctx)?,
            None => Box::new(AutoDecoder::new(ctx)),
        },
        Format::Text => {
            let mut d = text::TextDecoder::new();
            if let Some(re) = &ctx.line_format {
                d = d.with_line_format(re.clone());
            }
            Box::new(d)
        }
        Format::Hex => Box::new(binary::HexDecoder),
        Format::Cobs => Box::new(binary::CobsDecoder::new(false)),
        Format::Cbor => Box::new(binary::CobsDecoder::new(true)),
        Format::Defmt => defmt_decoder(ctx)?,
        Format::Off => Box::new(OffDecoder),
    })
}

#[cfg(feature = "defmt")]
fn defmt_decoder(ctx: &DecoderContext<'_>) -> Result<Box<dyn Decoder>, String> {
    let table = ctx.firmware.and_then(|f| f.defmt.clone()).ok_or_else(|| {
        "defmt needs the firmware's ELF file for its format strings; pass it with --elf".to_owned()
    })?;
    Ok(Box::new(defmt::DefmtDecoder::new(table)))
}

#[cfg(not(feature = "defmt"))]
fn defmt_decoder(_: &DecoderContext<'_>) -> Result<Box<dyn Decoder>, String> {
    Err("this build has no defmt support; rebuild dseg-rtt with the defmt feature".into())
}

/// Picks a format from the channel name and the firmware, if they settle it.
pub fn resolve_by_name(ctx: &DecoderContext<'_>) -> Option<Format> {
    let has_defmt = ctx.firmware.is_some_and(Firmware::has_defmt);
    let name = ctx.name.unwrap_or_default().to_ascii_lowercase();
    if name.contains("defmt") {
        return has_defmt.then_some(Format::Defmt);
    }
    if has_defmt && ctx.channel == 0 && name.is_empty() {
        return Some(Format::Defmt);
    }
    let any = |words: &[&str]| words.iter().any(|w| name.contains(w));
    if any(&["cbor"]) {
        Some(Format::Cbor)
    } else if any(&["cobs"]) {
        Some(Format::Cobs)
    } else if any(&["hex", "bin", "raw"]) {
        Some(Format::Hex)
    } else if any(&[
        "terminal", "term", "log", "console", "shell", "text", "stdout", "stderr", "printf",
        "debug",
    ]) {
        Some(Format::Text)
    } else {
        None
    }
}

/// Bytes collected before auto-detection decides.
const SNIFF_LEN: usize = 64;

/// Decides between text, COBS, CBOR and hex from the first bytes, then decodes with that.
#[derive(Debug)]
pub struct AutoDecoder {
    held: Vec<u8>,
    held_since: Option<u64>,
    inner: Option<Box<dyn Decoder>>,
    note: Option<String>,
    line_format: Option<Regex>,
}

impl AutoDecoder {
    fn new(ctx: &DecoderContext<'_>) -> Self {
        let named_defmt = ctx
            .name
            .is_some_and(|n| n.to_ascii_lowercase().contains("defmt"));
        Self {
            held: Vec::new(),
            held_since: None,
            inner: None,
            note: named_defmt.then(|| {
                format!(
                    "channel {} is named {:?} but no ELF with defmt tables was given, so it \
                     shows as hex; pass the firmware with --elf to decode it",
                    ctx.channel,
                    ctx.name.unwrap_or_default()
                )
            }),
            line_format: ctx.line_format.clone(),
        }
    }

    fn decide(&mut self, now_us: u64, out: &mut Vec<Record>) {
        let format = if self.note.is_some() {
            Format::Hex
        } else {
            sniff(&self.held)
        };
        if let Some(note) = self.note.take() {
            out.push(Record::new(Kind::Event, now_us, note).with_level(Level::Warn));
        }
        let ctx = DecoderContext {
            line_format: self.line_format.clone(),
            ..DecoderContext::default()
        };
        let mut inner = decoder_for(format, &ctx).expect("sniffed formats need no firmware");
        inner.feed(&std::mem::take(&mut self.held), now_us, out);
        self.inner = Some(inner);
    }
}

/// Guesses a format from sample bytes.
pub fn sniff(sample: &[u8]) -> Format {
    if sample.is_empty() {
        return Format::Text;
    }
    let mut binary = 0usize;
    let mut i = 0;
    while i < sample.len() {
        let b = sample[i];
        let texty = matches!(b, b'\t' | b'\n' | b'\r' | 0x1B | 0x20..=0x7E | 0x80..=0xFE)
            || (b == 0xFF
                && sample
                    .get(i + 1)
                    .is_none_or(|n| n.is_ascii_digit() || (b'A'..=b'F').contains(n)));
        if !texty {
            binary += 1;
        }
        i += 1;
    }
    if binary * 10 <= sample.len() {
        return Format::Text;
    }
    // Zero-delimited frames that decode as COBS are COBS; CBOR if the first one is CBOR.
    let frames: Vec<&[u8]> = sample
        .split(|&b| b == 0)
        .filter(|f| !f.is_empty())
        .collect();
    let complete = &frames[..frames
        .len()
        .saturating_sub(usize::from(!sample.ends_with(&[0])))];
    if !complete.is_empty() && sample.contains(&0) {
        let decoded: Option<Vec<Vec<u8>>> =
            complete.iter().map(|f| binary::cobs_decode(f)).collect();
        if let Some(decoded) = decoded {
            if decoded.iter().all(|p| cbor::decode(p).is_ok()) {
                return Format::Cbor;
            }
            return Format::Cobs;
        }
    }
    Format::Hex
}

impl Decoder for AutoDecoder {
    fn feed(&mut self, bytes: &[u8], now_us: u64, out: &mut Vec<Record>) {
        if let Some(inner) = &mut self.inner {
            inner.feed(bytes, now_us, out);
            return;
        }
        self.held.extend_from_slice(bytes);
        self.held_since.get_or_insert(now_us);
        let line_of_text = self.held.contains(&b'\n') && sniff(&self.held) == Format::Text;
        if self.held.len() >= SNIFF_LEN || line_of_text {
            self.decide(now_us, out);
        }
    }

    fn idle(&mut self, now_us: u64, out: &mut Vec<Record>) {
        match &mut self.inner {
            Some(inner) => inner.idle(now_us, out),
            None => {
                if self
                    .held_since
                    .is_some_and(|t| now_us.saturating_sub(t) >= 250_000)
                {
                    self.decide(now_us, out);
                }
            }
        }
    }

    fn flush(&mut self, now_us: u64, out: &mut Vec<Record>) {
        if self.inner.is_none() && !self.held.is_empty() {
            self.decide(now_us, out);
        }
        if let Some(inner) = &mut self.inner {
            inner.flush(now_us, out);
        }
    }

    fn reset(&mut self) {
        if let Some(inner) = &mut self.inner {
            inner.reset();
        }
        self.held.clear();
        self.held_since = None;
    }

    fn format(&self) -> Format {
        self.inner.as_ref().map_or(Format::Auto, |d| d.format())
    }
}

/// Discards everything.
#[derive(Debug)]
struct OffDecoder;

impl Decoder for OffDecoder {
    fn feed(&mut self, _: &[u8], _: u64, _: &mut Vec<Record>) {}
    fn format(&self) -> Format {
        Format::Off
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_formats() {
        assert_eq!(sniff(b"hello world\r\n\x1b[31mred\x1b[0m\n"), Format::Text);
        assert_eq!(sniff("温度=36°\n".as_bytes()), Format::Text);
        assert_eq!(sniff(b"\xff1err\n\xff0ok\n"), Format::Text);
        // {"a": 1} as COBS-framed CBOR, twice.
        assert_eq!(
            sniff(b"\x05\xa1\x61\x61\x01\x00\x05\xa1\x61\x61\x01\x00"),
            Format::Cbor
        );
        assert_eq!(sniff(b"\x03\x01\x02\x02\x03\x00"), Format::Cobs);
        assert_eq!(
            sniff(&[0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x10, 0x11]),
            Format::Hex
        );
    }

    #[test]
    fn names_decide_before_bytes() {
        let ctx = |name| DecoderContext {
            name: Some(name),
            ..DecoderContext::default()
        };
        assert_eq!(resolve_by_name(&ctx("Terminal")), Some(Format::Text));
        assert_eq!(resolve_by_name(&ctx("Telemetry-CBOR")), Some(Format::Cbor));
        assert_eq!(resolve_by_name(&ctx("defmt")), None);
        assert_eq!(resolve_by_name(&ctx("Sensor")), None);
    }

    #[test]
    fn auto_decides_on_the_first_line_or_when_idle() {
        let mut d = decoder_for(Format::Auto, &DecoderContext::default()).unwrap();
        let mut out = Vec::new();
        d.feed(b"boot ok\nsecond", 0, &mut out);
        assert_eq!(d.format(), Format::Text);
        assert_eq!(out.len(), 1);

        let mut d = decoder_for(Format::Auto, &DecoderContext::default()).unwrap();
        d.feed(&[1, 2, 3], 0, &mut out);
        assert_eq!(d.format(), Format::Auto);
        d.idle(300_000, &mut out);
        assert_eq!(d.format(), Format::Hex);
    }

    #[test]
    fn a_defmt_channel_without_an_elf_says_so() {
        let ctx = DecoderContext {
            name: Some("defmt"),
            ..DecoderContext::default()
        };
        let mut d = decoder_for(Format::Auto, &ctx).unwrap();
        let mut out = Vec::new();
        d.feed(&[0u8; 80], 0, &mut out);
        assert_eq!(out[0].kind, Kind::Event);
        assert!(out[0].text.contains("--elf"), "{}", out[0].text);
        assert_eq!(d.format(), Format::Hex);
        assert!(decoder_for(Format::Defmt, &ctx).is_err());
    }

    #[test]
    fn formats_parse() {
        assert_eq!("COBS+CBOR".parse::<Format>().unwrap(), Format::Cbor);
        assert!("pdf".parse::<Format>().is_err());
    }
}
