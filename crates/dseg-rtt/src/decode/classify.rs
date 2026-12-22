//! Picks the level, module and target timestamp out of a text log line.
//!
//! Firmware prints levels in many styles. These are recognised:
//!
//! | Style | Example |
//! |-------|---------|
//! | Zephyr | `[00:00:01.234,567] <err> i2c: timeout` |
//! | ESP-IDF | `E (1234) wifi: disconnected` |
//! | Rust `env_logger` | `[2026-12-20T02:31:07Z WARN  app::motor] stall` |
//! | Bracketed | `[ERROR] motor: stall`, `[W] [motor] stall`, `[12.5] [INF] boot` |
//! | Angled | `<E> stall` |
//! | Word | `ERROR motor: stall`, `Warning: low battery`, `E: stall`, `0.512 INFO boot` |
//!
//! The text of a line is never changed; classification only fills in fields beside it.
//! When no level is printed, a line drawn in red reads as an error and one in yellow as a
//! warning, which is how SEGGER's own examples mark them.

use std::sync::LazyLock;

use regex::Regex;

use crate::record::Level;

/// What classification found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Classified {
    /// The level, if the line names one.
    pub level: Option<Level>,
    /// The module or tag, if the line names one.
    pub module: Option<String>,
    /// The target's timestamp, if the line starts with one.
    pub target_time: Option<String>,
}

static ZEPHYR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\[(?P<ts>[0-9:.,]+)\]\s+)?<(?P<lvl>err|wrn|inf|dbg)>\s+(?P<mod>[\w./-]+):\s")
        .expect("valid regex")
});

static ESP_IDF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?P<lvl>[EWIDV]) \((?P<ts>\d+)\) (?P<mod>[^:\s]+):\s").expect("valid regex")
});

static ENV_LOGGER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\[(?P<ts>\S+)\s+(?P<lvl>ERROR|WARN|INFO|DEBUG|TRACE)\s+(?P<mod>[\w:]+)\]\s")
        .expect("valid regex")
});

static LEADING_TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\[?\s*(?P<ts>(?:\d+:)*\d+(?:[.,]\d+)?)\s*\]?\s+").expect("valid regex")
});

/// Level words recognised before a colon or space; single letters need brackets, angles or
/// a colon.
const LEVEL_WORDS: &[&str] = &[
    "fatal", "critical", "crit", "error", "err", "warning", "warn", "wrn", "notice", "info", "inf",
    "debug", "dbg", "trace", "trc", "verbose", "vrb",
];

fn level_word(word: &str) -> Option<Level> {
    let lower = word.to_ascii_lowercase();
    if LEVEL_WORDS.contains(&lower.as_str()) {
        Level::parse_loose(&lower)
    } else {
        None
    }
}

fn level_letter(word: &str) -> Option<Level> {
    match word {
        "E" | "F" => Some(Level::Error),
        "W" => Some(Level::Warn),
        "I" | "N" => Some(Level::Info),
        "D" => Some(Level::Debug),
        "T" | "V" => Some(Level::Trace),
        _ => None,
    }
}

/// Classifies one line of plain text (colour codes already removed).
pub fn classify(line: &str) -> Classified {
    for (re, letter_levels) in [(&*ZEPHYR, false), (&*ESP_IDF, true), (&*ENV_LOGGER, false)] {
        if let Some(c) = re.captures(line) {
            let lvl = &c["lvl"];
            let level = if letter_levels {
                level_letter(lvl)
            } else {
                Level::parse_loose(lvl)
            };
            return Classified {
                level,
                module: c.name("mod").map(|m| m.as_str().to_owned()),
                target_time: c.name("ts").map(|m| m.as_str().to_owned()),
            };
        }
    }
    generic(line)
}

fn generic(line: &str) -> Classified {
    let mut out = Classified::default();
    let mut rest = line.trim_start();
    if let Some(c) = LEADING_TIME.captures(rest) {
        let after = &rest[c.get(0).map_or(0, |m| m.end())..];
        // Only a timestamp if a level follows; "42 bottles" is not a timestamp.
        if take_level(after).is_some() {
            out.target_time = Some(c["ts"].to_owned());
            rest = after;
        }
    }
    let Some((level, after, module_may_follow)) = take_level(rest) else {
        return out;
    };
    out.level = Some(level);
    if module_may_follow {
        out.module = take_module(after.trim_start());
    }
    out
}

/// Takes a level token from the start of `s`. Returns the level, the rest of the line and
/// whether a module name may follow (it may not after `LEVEL:`, where the message starts).
fn take_level(s: &str) -> Option<(Level, &str, bool)> {
    for (open, close) in [('[', ']'), ('<', '>')] {
        if let Some(inner) = s.strip_prefix(open) {
            let end = inner.find(close)?;
            let token = inner[..end].trim();
            let level = level_word(token).or_else(|| level_letter(token))?;
            return Some((level, &inner[end + 1..], true));
        }
    }
    let end = s
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(s.len());
    let word = &s[..end];
    let after = &s[end..];
    if let Some(rest) = after.strip_prefix(':') {
        if !rest.is_empty() && !rest.starts_with(' ') {
            return None;
        }
        let level = level_word(word).or_else(|| level_letter(word))?;
        return Some((level, rest, false));
    }
    if after.starts_with([' ', '\t']) || after.is_empty() {
        // A bare word counts only in capitals ("ERROR boot", not "Error boot"), since
        // capitalised words start ordinary sentences.
        if word.len() > 1 && word.chars().all(|c| c.is_ascii_uppercase()) {
            return level_word(word).map(|l| (l, after, true));
        }
    }
    None
}

/// Takes `[module]` or `module:` from the start of `s`.
fn take_module(s: &str) -> Option<String> {
    if let Some(inner) = s.strip_prefix('[') {
        let end = inner.find(']')?;
        let name = &inner[..end];
        return is_module_name(name).then(|| name.to_owned());
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-' | b'/') {
            i += 1;
        } else if c == b':' && bytes.get(i + 1) == Some(&b':') {
            i += 2;
        } else {
            break;
        }
    }
    let name = &s[..i];
    let followed_by_colon = s[i..].starts_with(':')
        && s[i + 1..]
            .chars()
            .next()
            .is_none_or(|c| c == ' ' || c == '\t');
    (followed_by_colon && is_module_name(name)).then(|| name.to_owned())
}

fn is_module_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-/:".contains(c))
}

/// The level implied by the colour a line starts with: red for errors, yellow for warnings.
pub fn level_from_colour(styled: &str) -> Option<Level> {
    let rest = styled.strip_prefix("\x1b[")?;
    let end = rest.find('m')?;
    let mut level = None;
    for code in rest[..end].split(';') {
        match code {
            "31" | "91" => level = Some(Level::Error),
            "33" | "93" => level = Some(Level::Warn),
            _ => {}
        }
    }
    level
}

/// Removes ANSI escape sequences (CSI sequences such as colours, and two-byte escapes).
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                // Operating system command: runs to BEL or ESC \.
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(line: &str) -> (Option<Level>, Option<String>, Option<String>) {
        let c = classify(line);
        (c.level, c.module, c.target_time)
    }

    fn s(x: &str) -> Option<String> {
        Some(x.to_owned())
    }

    #[test]
    fn recognises_common_styles() {
        use Level::*;
        assert_eq!(
            c("[00:00:01.234,567] <err> i2c: timeout"),
            (Some(Error), s("i2c"), s("00:00:01.234,567"))
        );
        assert_eq!(c("<wrn> net: slow"), (Some(Warn), s("net"), None));
        assert_eq!(
            c("E (1234) wifi: gone"),
            (Some(Error), s("wifi"), s("1234"))
        );
        assert_eq!(
            c("[2026-12-20T02:31:07Z WARN  app::motor] stall"),
            (Some(Warn), s("app::motor"), s("2026-12-20T02:31:07Z"))
        );
        assert_eq!(c("[ERROR] motor: stall"), (Some(Error), s("motor"), None));
        assert_eq!(c("[W] [motor] stall"), (Some(Warn), s("motor"), None));
        assert_eq!(c("[ 12.5] [INF] boot"), (Some(Info), None, s("12.5")));
        assert_eq!(c("<E> stall"), (Some(Error), None, None));
        assert_eq!(c("ERROR motor: stall"), (Some(Error), s("motor"), None));
        assert_eq!(c("Warning: low battery"), (Some(Warn), None, None));
        assert_eq!(c("E: stall"), (Some(Error), None, None));
        assert_eq!(c("0.512 INFO  boot done"), (Some(Info), None, s("0.512")));
        assert_eq!(c("DEBUG app::net: up"), (Some(Debug), s("app::net"), None));
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for line in [
            "Error handling is hard",
            "I think so",
            "42 bottles of beer",
            "Info about things",
            "ERROR:x",
            "rpm=1200 temp=36.5",
            "",
        ] {
            assert_eq!(classify(line), Classified::default(), "{line}");
        }
    }

    #[test]
    fn a_colon_after_the_level_starts_the_message() {
        assert_eq!(
            c("ERROR: Timeout: retrying"),
            (Some(Level::Error), None, None)
        );
    }

    #[test]
    fn colours_imply_levels() {
        assert_eq!(level_from_colour("\x1b[1;31mboom"), Some(Level::Error));
        assert_eq!(level_from_colour("\x1b[93mhmm"), Some(Level::Warn));
        assert_eq!(level_from_colour("\x1b[32mfine"), None);
        assert_eq!(level_from_colour("plain"), None);
    }

    #[test]
    fn strips_escape_sequences() {
        assert_eq!(strip_ansi("\x1b[1;31mred\x1b[0m text"), "red text");
        assert_eq!(strip_ansi("a\x1b]0;title\x07b"), "ab");
        assert_eq!(strip_ansi("\x1b[2Kclear"), "clear");
    }
}
