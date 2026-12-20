//! defmt channels, decoded with the format strings in the firmware's ELF file.

use std::sync::Arc;

use defmt_decoder::{DecodeError, Encoding, Frame, Locations, Table};

use super::Decoder;
use crate::record::{Kind, Level, Record};

/// The defmt format strings and source locations of one firmware image.
pub struct DefmtTable {
    table: Table,
    locations: Locations,
}

impl std::fmt::Debug for DefmtTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DefmtTable")
            .field("encoding", &self.table.encoding())
            .field("locations", &self.locations.len())
            .finish()
    }
}

impl DefmtTable {
    /// Reads the table from ELF bytes; `None` if the image does not use defmt.
    pub fn from_elf(elf: &[u8]) -> Result<Option<Self>, String> {
        let Some(table) = Table::parse(elf).map_err(|e| format!("defmt table: {e}"))? else {
            return Ok(None);
        };
        // Locations need debug information; without it lines still decode, just without
        // module and file.
        let locations = table.get_locations(elf).unwrap_or_default();
        Ok(Some(Self { table, locations }))
    }

    /// Wraps a table built some other way.
    pub fn from_table(table: Table, locations: Locations) -> Self {
        Self { table, locations }
    }

    /// Whether frames are rzCOBS-framed, which lets decoding recover from lost bytes.
    pub fn can_recover(&self) -> bool {
        self.table.encoding().can_recover()
    }
}

/// Decodes defmt frames from an RTT channel.
#[derive(Debug)]
pub struct DefmtDecoder {
    table: Arc<DefmtTable>,
    buf: Vec<u8>,
    stalled: bool,
}

impl DefmtDecoder {
    /// A decoder for the given table.
    pub fn new(table: Arc<DefmtTable>) -> Self {
        Self {
            table,
            buf: Vec::new(),
            stalled: false,
        }
    }

    fn record(&self, frame: &Frame<'_>, now_us: u64) -> Record {
        let mut r = Record::new(Kind::Defmt, now_us, frame.display_message().to_string());
        r.level = frame.level().and_then(|l| Level::parse_loose(l.as_str()));
        r.target_time = frame.display_timestamp().map(|t| t.to_string());
        if let Some(loc) = self.table.locations.get(&frame.index()) {
            r.module = Some(loc.module.clone());
            r.location = Some(format!("{}:{}", loc.file.display(), loc.line));
        }
        r
    }

    fn warn(now_us: u64, text: &str) -> Record {
        Record::new(Kind::Defmt, now_us, text).with_level(Level::Warn)
    }

    fn feed_raw(&mut self, now_us: u64, out: &mut Vec<Record>) {
        while !self.stalled && !self.buf.is_empty() {
            match self.table.table.decode(&self.buf) {
                Ok((frame, consumed)) => {
                    let r = self.record(&frame, now_us);
                    out.push(r);
                    self.buf.drain(..consumed);
                }
                Err(DecodeError::UnexpectedEof) => break,
                Err(DecodeError::Malformed) => {
                    self.stalled = true;
                    self.buf.clear();
                    out.push(Self::warn(
                        now_us,
                        "malformed defmt frame; the raw encoding cannot find the next frame, \
                         so this channel stays silent until the target resets. Building the \
                         firmware with defmt's rzcobs encoding lets decoding recover",
                    ));
                }
            }
        }
    }

    fn feed_rzcobs(&mut self, now_us: u64, out: &mut Vec<Record>) {
        while let Some(zero) = self.buf.iter().position(|&b| b == 0) {
            let frame: Vec<u8> = self.buf.drain(..=zero).collect();
            let frame = &frame[..frame.len() - 1];
            if frame.is_empty() {
                continue;
            }
            let decoded = rzcobs_decode(frame)
                .ok_or("bad rzCOBS framing")
                .and_then(|bytes| {
                    self.table
                        .table
                        .decode(&bytes)
                        .map(|(f, _)| self.record(&f, now_us))
                        .map_err(|_| "frame does not match the ELF's format strings")
                });
            match decoded {
                Ok(r) => out.push(r),
                Err(why) => out.push(Self::warn(
                    now_us,
                    &format!("skipped a defmt frame: {why} (lost bytes, or a different ELF?)"),
                )),
            }
        }
    }
}

impl Decoder for DefmtDecoder {
    fn feed(&mut self, bytes: &[u8], now_us: u64, out: &mut Vec<Record>) {
        if self.stalled {
            return;
        }
        self.buf.extend_from_slice(bytes);
        match self.table.table.encoding() {
            Encoding::Rzcobs => self.feed_rzcobs(now_us, out),
            _ => self.feed_raw(now_us, out),
        }
    }

    fn reset(&mut self) {
        self.buf.clear();
        self.stalled = false;
    }

    fn format(&self) -> super::Format {
        super::Format::Defmt
    }
}

/// Decodes one rzCOBS frame (without its zero delimiter); `None` if it is malformed.
///
/// rzCOBS is decoded from the end: each code byte says which of the next seven bytes
/// (counting backwards) are zeros that were left out, or gives a run of literal bytes.
pub fn rzcobs_decode(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() * 2);
    let mut it = data.iter().rev().copied();
    while let Some(code) = it.next() {
        match code {
            0 => return None,
            0x01..=0x7F => {
                for i in 0..7 {
                    if code & (1 << (6 - i)) == 0 {
                        out.push(it.next()?);
                    } else {
                        out.push(0);
                    }
                }
            }
            0x80..=0xFE => {
                out.push(0);
                for _ in 0..(code & 0x7F) + 7 {
                    out.push(it.next()?);
                }
            }
            0xFF => {
                for _ in 0..134 {
                    out.push(it.next()?);
                }
            }
        }
    }
    out.reverse();
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(encoding: &str) -> Arc<DefmtTable> {
        let json = format!(
            r#"{{
                "timestamp": {{"string": {{"tag": "Timestamp", "string": "{{=u32:us}}"}},
                               "raw_symbol": "ts"}},
                "entries": {{
                    "0": {{"string": {{"tag": "Info", "string": "boot v{{=u8}}"}},
                           "raw_symbol": "a"}},
                    "1": {{"string": {{"tag": "Error", "string": "i2c timeout at {{=u16:#x}}"}},
                           "raw_symbol": "b"}}
                }},
                "bitflags": {{}},
                "encoding": "{encoding}"
            }}"#
        );
        let table: Table = serde_json::from_str(&json).unwrap();
        Arc::new(DefmtTable::from_table(table, Locations::new()))
    }

    #[test]
    fn decodes_raw_frames_split_across_feeds() {
        let mut d = DefmtDecoder::new(table("Raw"));
        let mut out = Vec::new();
        // index 0, timestamp 1500 us, u8 3; then index 1, timestamp 2000 us, u16 0x48.
        let bytes = [
            0x00, 0x00, 0xDC, 0x05, 0x00, 0x00, 0x03, 0x01, 0x00, 0xD0, 0x07, 0x00, 0x00, 0x48,
            0x00,
        ];
        d.feed(&bytes[..4], 10, &mut out);
        assert!(out.is_empty());
        d.feed(&bytes[4..], 20, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].text, "boot v3");
        assert_eq!(out[0].level, Some(Level::Info));
        assert!(out[0].target_time.is_some());
        assert_eq!(out[1].text, "i2c timeout at 0x48");
        assert_eq!(out[1].level, Some(Level::Error));
    }

    #[test]
    fn raw_streams_stop_on_garbage() {
        let mut d = DefmtDecoder::new(table("Raw"));
        let mut out = Vec::new();
        d.feed(&[0x63, 0x00, 1, 2, 3, 4, 5], 0, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].level, Some(Level::Warn));
        d.feed(&[0, 0, 0, 0, 0, 0, 3], 0, &mut out);
        assert_eq!(out.len(), 1, "stays quiet until reset");
        d.reset();
        d.feed(&[0, 0, 0, 0, 0, 0, 3], 0, &mut out);
        assert_eq!(out[1].text, "boot v3");
    }

    /// Encodes with rzCOBS for tests. Handles whole seven-byte groups that hold at least
    /// one zero, which is all the tests need.
    fn rzcobs_encode(data: &[u8]) -> Vec<u8> {
        assert_eq!(data.len() % 7, 0);
        let mut out = Vec::new();
        for group in data.chunks(7) {
            let mut zeros = 0u8;
            for (i, &b) in group.iter().enumerate() {
                if b == 0 {
                    zeros |= 1 << i;
                } else {
                    out.push(b);
                }
            }
            assert_ne!(zeros, 0);
            out.push(zeros);
        }
        out
    }

    #[test]
    fn rzcobs_frames_recover_from_damage() {
        let mut d = DefmtDecoder::new(table("Rzcobs"));
        let frame = [0x00, 0x00, 0xDC, 0x05, 0x00, 0x00, 0x03];
        let mut stream = rzcobs_encode(&frame);
        assert_eq!(rzcobs_decode(&stream).as_deref(), Some(&frame[..]));
        stream.push(0);
        let mut damaged = vec![0x55, 0x00];
        damaged.extend_from_slice(&stream);
        let mut out = Vec::new();
        d.feed(&damaged, 0, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].level, Some(Level::Warn));
        assert_eq!(out[1].text, "boot v3");
    }
}
