//! Text channels: lines, colours, levels and SEGGER virtual terminals.

use regex::Regex;

use super::classify::{classify, level_from_colour, strip_ansi};
use super::{Decoder, Format};
use crate::record::{Kind, Level, Record};

/// SEGGER's escape for switching virtual terminals: `0xFF` followed by `'0'`..`'9'` or
/// `'A'`..`'F'` (as sent by `SEGGER_RTT_SetTerminal` and `SEGGER_RTT_TerminalOut`).
const TERMINAL_ESCAPE: u8 = 0xFF;

/// Lines longer than this are cut and emitted as partial lines.
const MAX_LINE: usize = 4096;

fn terminal_id(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

#[derive(Clone, Debug, Default)]
struct Pending {
    bytes: Vec<u8>,
    last_us: u64,
}

/// Decodes a text channel into one record per line.
///
/// Each virtual terminal keeps its own partial line, so a message that
/// `SEGGER_RTT_TerminalOut` sends to terminal 1 in the middle of a terminal 0 line does not
/// break that line. Carriage returns are dropped. A partial line that sits idle for the
/// configured time is flushed with `partial` set, so prompts without a newline still show.
#[derive(Debug)]
pub struct TextDecoder {
    pending: Vec<Pending>,
    terminal: u8,
    escape: bool,
    terminals_used: bool,
    idle_flush_us: u64,
    line_format: Option<Regex>,
}

impl Default for TextDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl TextDecoder {
    /// A decoder that flushes idle partial lines after 250 ms.
    pub fn new() -> Self {
        Self {
            pending: vec![Pending::default(); 16],
            terminal: 0,
            escape: false,
            terminals_used: false,
            idle_flush_us: 250_000,
            line_format: None,
        }
    }

    /// Sets how long a partial line waits for its newline before it is flushed.
    pub fn with_idle_flush(mut self, micros: u64) -> Self {
        self.idle_flush_us = micros;
        self
    }

    /// Uses a regular expression to classify lines instead of the built-in styles. Named
    /// groups `level`, `module` and `ts` fill in those fields; lines that do not match are
    /// classified by the built-in styles.
    pub fn with_line_format(mut self, re: Regex) -> Self {
        self.line_format = Some(re);
        self
    }

    fn emit(&mut self, terminal: u8, now_us: u64, partial: bool, out: &mut Vec<Record>) {
        let pending = std::mem::take(&mut self.pending[terminal as usize].bytes);
        let raw = String::from_utf8_lossy(&pending);
        let has_escapes = raw.contains('\x1b');
        let text = if has_escapes {
            strip_ansi(&raw)
        } else {
            raw.clone().into_owned()
        };
        let mut record = Record::new(Kind::Text, now_us, text);
        let mut fields = self
            .line_format
            .as_ref()
            .and_then(|re| re.captures(&record.text))
            .map(|c| super::classify::Classified {
                level: c.name("level").and_then(|m| Level::parse_loose(m.as_str())),
                module: c.name("module").map(|m| m.as_str().to_owned()),
                target_time: c.name("ts").map(|m| m.as_str().to_owned()),
            })
            .unwrap_or_else(|| classify(&record.text));
        if fields.level.is_none() && has_escapes {
            fields.level = level_from_colour(&raw);
        }
        record.level = fields.level;
        record.module = fields.module;
        record.target_time = fields.target_time;
        if has_escapes {
            record.styled = Some(raw.into_owned());
        }
        if self.terminals_used {
            record.terminal = Some(terminal);
        }
        record.partial = partial;
        out.push(record);
    }
}

impl Decoder for TextDecoder {
    fn feed(&mut self, bytes: &[u8], now_us: u64, out: &mut Vec<Record>) {
        for &b in bytes {
            if self.escape {
                self.escape = false;
                if let Some(t) = terminal_id(b) {
                    self.terminal = t;
                    self.terminals_used = true;
                    continue;
                }
            }
            if b == TERMINAL_ESCAPE {
                self.escape = true;
                continue;
            }
            let t = self.terminal;
            match b {
                b'\n' => self.emit(t, now_us, false, out),
                b'\r' => {}
                _ => {
                    let p = &mut self.pending[t as usize];
                    p.bytes.push(b);
                    p.last_us = now_us;
                    if p.bytes.len() >= MAX_LINE {
                        self.emit(t, now_us, true, out);
                    }
                }
            }
        }
    }

    fn idle(&mut self, now_us: u64, out: &mut Vec<Record>) {
        for t in 0..self.pending.len() {
            let p = &self.pending[t];
            if !p.bytes.is_empty() && now_us.saturating_sub(p.last_us) >= self.idle_flush_us {
                self.emit(t as u8, now_us, true, out);
            }
        }
    }

    fn reset(&mut self) {
        for p in &mut self.pending {
            p.bytes.clear();
        }
        self.terminal = 0;
        self.escape = false;
    }

    fn flush(&mut self, now_us: u64, out: &mut Vec<Record>) {
        for t in 0..self.pending.len() {
            if !self.pending[t].bytes.is_empty() {
                self.emit(t as u8, now_us, true, out);
            }
        }
    }

    fn format(&self) -> Format {
        Format::Text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(d: &mut TextDecoder, bytes: &[u8]) -> Vec<Record> {
        let mut out = Vec::new();
        d.feed(bytes, 1_000, &mut out);
        out
    }

    #[test]
    fn splits_lines_across_feeds() {
        let mut d = TextDecoder::new();
        assert!(decode(&mut d, b"hel").is_empty());
        let out = decode(&mut d, b"lo\r\nworld\n[WRN] x");
        let texts: Vec<_> = out.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["hello", "world"]);
        assert!(out.iter().all(|r| r.terminal.is_none() && !r.partial));
    }

    #[test]
    fn keeps_colour_and_derives_levels() {
        let mut d = TextDecoder::new();
        let out = decode(&mut d, b"\x1b[1;31mdisk on fire\x1b[0m\n<inf> app: ok\n");
        assert_eq!(out[0].text, "disk on fire");
        assert_eq!(out[0].level, Some(Level::Error));
        assert_eq!(
            out[0].styled.as_deref(),
            Some("\x1b[1;31mdisk on fire\x1b[0m")
        );
        assert_eq!(out[1].level, Some(Level::Info));
        assert_eq!(out[1].module.as_deref(), Some("app"));
        assert!(out[1].styled.is_none());
    }

    #[test]
    fn virtual_terminals_keep_their_own_lines() {
        let mut d = TextDecoder::new();
        // Terminal 0 starts a line; TerminalOut sends a whole line to terminal 1 and
        // switches back; terminal 0 finishes its line.
        let out = decode(&mut d, b"temp=\xff1ERR: overheat\n\xff036\n");
        assert_eq!(out.len(), 2);
        assert_eq!(
            (out[0].terminal, out[0].text.as_str()),
            (Some(1), "ERR: overheat")
        );
        assert_eq!(
            (out[1].terminal, out[1].text.as_str()),
            (Some(0), "temp=36")
        );
    }

    #[test]
    fn idle_partial_lines_flush() {
        let mut d = TextDecoder::new().with_idle_flush(100);
        let mut out = Vec::new();
        d.feed(b"login: ", 1_000, &mut out);
        d.idle(1_050, &mut out);
        assert!(out.is_empty());
        d.idle(1_100, &mut out);
        assert_eq!(out.len(), 1);
        assert!(out[0].partial);
        assert_eq!(out[0].text, "login: ");
    }

    #[test]
    fn custom_line_formats_win() {
        let re = Regex::new(r"^(?P<ts>\d+) (?P<level>\w) (?P<module>\w+)\|").unwrap();
        let mut d = TextDecoder::new().with_line_format(re);
        let out = decode(&mut d, b"12 W pwr|brownout\n[ERROR] other\n");
        assert_eq!(out[0].level, Some(Level::Warn));
        assert_eq!(out[0].module.as_deref(), Some("pwr"));
        assert_eq!(out[0].target_time.as_deref(), Some("12"));
        assert_eq!(out[1].level, Some(Level::Error));
    }

    #[test]
    fn long_lines_are_cut() {
        let mut d = TextDecoder::new();
        let out = decode(&mut d, &vec![b'x'; MAX_LINE + 10]);
        assert_eq!(out.len(), 1);
        assert!(out[0].partial);
        assert_eq!(out[0].text.len(), MAX_LINE);
    }
}
