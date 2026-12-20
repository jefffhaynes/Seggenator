//! The probe-rs command line tool as a [`Reference`].
//!
//! Commands used (probe-rs 0.24 and later):
//!
//! - `probe-rs read --chip CHIP [--probe SELECTOR] b32 ADDRESS WORDS`, whose output is
//!   hex words, optionally after an `address:` prefix on each line;
//! - `probe-rs download --chip CHIP [--probe SELECTOR] --verify --disable-progressbars
//!   [--binary-format hex] PATH`, with the format flag for Intel HEX files;
//! - `probe-rs --version`.
//!
//! Every command run is kept in [`ProbeRsCli::commands`], so a report can show exactly
//! what ran.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Reference;

/// The probe-rs command line tool.
#[derive(Clone, Debug)]
pub struct ProbeRsCli {
    /// The program to run.
    pub program: PathBuf,
    /// probe-rs chip name, such as `STM32F407VGTx`.
    pub chip: String,
    /// probe-rs probe selector (`VID:PID` or `VID:PID:SERIAL`), when more than one probe
    /// is connected.
    pub probe: Option<String>,
    /// Command lines run so far.
    pub commands: Vec<String>,
}

impl ProbeRsCli {
    /// Uses `program` for `chip`.
    pub fn new(program: impl Into<PathBuf>, chip: &str, probe: Option<&str>) -> Self {
        Self {
            program: program.into(),
            chip: chip.into(),
            probe: probe.map(str::to_owned),
            commands: Vec::new(),
        }
    }

    /// The tool's version line.
    pub fn version(&mut self) -> Result<String, String> {
        self.run(&["--version".into()], false)
            .map(|out| out.trim().to_owned())
    }

    fn run(&mut self, args: &[String], target: bool) -> Result<String, String> {
        let mut all: Vec<String> = Vec::new();
        if let Some((sub, rest)) = args.split_first() {
            all.push(sub.clone());
            if target {
                all.push("--chip".into());
                all.push(self.chip.clone());
                if let Some(probe) = &self.probe {
                    all.push("--probe".into());
                    all.push(probe.clone());
                }
            }
            all.extend(rest.iter().cloned());
        }
        self.commands
            .push(format!("{} {}", self.program.display(), all.join(" ")));
        let output = Command::new(&self.program)
            .args(&all)
            .output()
            .map_err(|e| format!("cannot run {}: {e}", self.program.display()))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let last = stderr
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("no error output");
            return Err(format!(
                "probe-rs exited with {}: {}",
                output.status,
                last.trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

impl Reference for ProbeRsCli {
    fn name(&self) -> String {
        "probe-rs".into()
    }

    fn read(&mut self, address: u64, len: usize) -> Result<Vec<u8>, String> {
        if !address.is_multiple_of(4) || !len.is_multiple_of(4) {
            return Err("probe-rs reads here are whole words: align address and length".into());
        }
        let args = [
            "read".to_owned(),
            "b32".to_owned(),
            format!("{address:#x}"),
            (len / 4).to_string(),
        ];
        let out = self.run(&args, true)?;
        let data = parse_words(&out)?;
        if data.len() != len {
            return Err(format!(
                "probe-rs returned {} bytes instead of {len}",
                data.len()
            ));
        }
        Ok(data)
    }

    fn flash(&mut self, image: &Path) -> Result<(), String> {
        let mut args = vec![
            "download".to_owned(),
            "--verify".to_owned(),
            "--disable-progressbars".to_owned(),
        ];
        let hex = image
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("hex") || e.eq_ignore_ascii_case("ihex"));
        if hex {
            args.extend(["--binary-format".to_owned(), "hex".to_owned()]);
        }
        args.push(image.display().to_string());
        self.run(&args, true).map(drop)
    }
}

/// Parses `probe-rs read` output: hex tokens of 2, 4, 8 or 16 digits, each a
/// little-endian value, optionally after an `address:` prefix on each line.
pub fn parse_words(text: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    for line in text.lines() {
        let values = match line.split_once(':') {
            Some((_, rest)) => rest,
            None => line,
        };
        for token in values.split_whitespace() {
            let token = token.trim_start_matches("0x");
            let width = match token.len() {
                2 | 4 | 8 | 16 => token.len() / 2,
                _ => return Err(format!("unexpected token `{token}` in probe-rs output")),
            };
            let value = u64::from_str_radix(token, 16)
                .map_err(|_| format!("unexpected token `{token}` in probe-rs output"))?;
            bytes.extend_from_slice(&value.to_le_bytes()[..width]);
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_tables_and_plain_lists_parse_alike() {
        let table = "08000000: 20001000 08000199\n08000008: 0800019f 080001a1\n";
        let plain = "20001000 08000199 0800019f 080001a1\n";
        let expected = [
            0x00, 0x10, 0x00, 0x20, 0x99, 0x01, 0x00, 0x08, 0x9F, 0x01, 0x00, 0x08, 0xA1, 0x01,
            0x00, 0x08,
        ];
        assert_eq!(parse_words(table).unwrap(), expected);
        assert_eq!(parse_words(plain).unwrap(), expected);
    }

    #[test]
    fn stray_output_is_an_error() {
        assert!(parse_words("WARN something odd").is_err());
    }
}
