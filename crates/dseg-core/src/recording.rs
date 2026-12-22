//! Recording CMSIS-DAP traffic and playing it back.
//!
//! [`Recorder`] wraps a [`DapTransport`] and writes every packet it carries to a text log.
//! [`Replay`] is a transport that answers from such a log instead of a probe. Together
//! they let a session against a real board become a test that runs in CI without the
//! board: the code under test must send exactly the recorded commands, and gets back
//! exactly the recorded answers.
//!
//! The log format is line based and meant to be read and diffed by people:
//!
//! ```text
//! # dseg-recording 1
//! # chip: nRF52840
//! > 00 ff
//! < 00 02 00 02
//! ```
//!
//! `>` lines are commands from the host, `<` lines are the probe's responses, both as
//! hexadecimal bytes. Lines starting with `#` are comments; the first must name the
//! format version.

use std::collections::VecDeque;
use std::io::Write;
use std::path::Path;

use crate::cmsis_dap::DapTransport;
use crate::{Error, Result};

/// First line of every recording.
pub const HEADER: &str = "# dseg-recording 1";

/// One packet of a recording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packet {
    /// A command from the host.
    Command(Vec<u8>),
    /// A response from the probe.
    Response(Vec<u8>),
}

/// A parsed recording.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recording {
    /// Comment lines after the header, without their `# `.
    pub comments: Vec<String>,
    /// The packets, in order.
    pub packets: Vec<Packet>,
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    text.split_whitespace()
        .map(|b| u8::from_str_radix(b, 16).ok())
        .collect()
}

impl Recording {
    /// Parses the text format.
    pub fn parse(text: &str) -> Result<Self> {
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some(HEADER) {
            return Err(Error::InvalidArgument(
                "not a dseg recording: the first line must be `# dseg-recording 1`",
            ));
        }
        let mut recording = Recording::default();
        for (number, line) in lines.enumerate() {
            let line = line.trim();
            let bad = || {
                Error::Target(format!(
                    "recording line {}: expected `>` or `<` and hex bytes",
                    number + 2
                ))
            };
            if line.is_empty() {
                continue;
            }
            if let Some(comment) = line.strip_prefix('#') {
                recording.comments.push(comment.trim().to_owned());
            } else if let Some(bytes) = line.strip_prefix('>') {
                recording
                    .packets
                    .push(Packet::Command(unhex(bytes).ok_or_else(bad)?));
            } else if let Some(bytes) = line.strip_prefix('<') {
                recording
                    .packets
                    .push(Packet::Response(unhex(bytes).ok_or_else(bad)?));
            } else {
                return Err(bad());
            }
        }
        Ok(recording)
    }

    /// Reads and parses a recording file.
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Transport(format!("reading {}: {e}", path.display())))?;
        Self::parse(&text)
    }

    /// The text format.
    pub fn to_text(&self) -> String {
        let mut out = String::from(HEADER);
        out.push('\n');
        for comment in &self.comments {
            out.push_str("# ");
            out.push_str(comment);
            out.push('\n');
        }
        for packet in &self.packets {
            match packet {
                Packet::Command(b) => out.push_str(&format!("> {}\n", hex(b))),
                Packet::Response(b) => out.push_str(&format!("< {}\n", hex(b))),
            }
        }
        out
    }
}

/// A transport that logs every packet of an inner transport.
///
/// Each packet is written and flushed as it passes, so a recording survives a crash or an
/// unplugged probe up to the last packet.
#[derive(Debug)]
pub struct Recorder<T, W: Write> {
    inner: T,
    log: W,
}

impl<T: DapTransport, W: Write> Recorder<T, W> {
    /// Records `inner` into `log`, starting with the header and `comments`.
    pub fn new(inner: T, mut log: W, comments: &[&str]) -> Result<Self> {
        let io = |e: std::io::Error| Error::Transport(format!("writing the recording: {e}"));
        writeln!(log, "{HEADER}").map_err(io)?;
        for comment in comments {
            writeln!(log, "# {comment}").map_err(io)?;
        }
        log.flush().map_err(io)?;
        Ok(Self { inner, log })
    }

    /// The transport being recorded.
    pub fn inner(&mut self) -> &mut T {
        &mut self.inner
    }

    /// Returns the transport and the log.
    pub fn into_parts(self) -> (T, W) {
        (self.inner, self.log)
    }

    fn line(&mut self, marker: char, bytes: &[u8]) -> Result<()> {
        writeln!(self.log, "{marker} {}", hex(bytes))
            .and_then(|()| self.log.flush())
            .map_err(|e| Error::Transport(format!("writing the recording: {e}")))
    }
}

impl<T: DapTransport, W: Write> DapTransport for Recorder<T, W> {
    fn write_packet(&mut self, packet: &[u8]) -> Result<()> {
        self.line('>', packet)?;
        self.inner.write_packet(packet)
    }

    fn read_packet(&mut self, buf: &mut [u8]) -> Result<usize> {
        let n = self.inner.read_packet(buf)?;
        self.line('<', &buf[..n])?;
        Ok(n)
    }
}

/// A transport that answers from a [`Recording`].
///
/// Every command must equal the next recorded command; a difference is reported with
/// [`Error::Target`], naming the packet and both versions, and the replay stops there.
#[derive(Debug)]
pub struct Replay {
    packets: VecDeque<Packet>,
    position: usize,
    diverged: bool,
}

impl Replay {
    /// Plays back `recording`.
    pub fn new(recording: Recording) -> Self {
        Self {
            packets: recording.packets.into(),
            position: 0,
            diverged: false,
        }
    }

    /// Whether every recorded packet has been used.
    pub fn is_finished(&self) -> bool {
        self.packets.is_empty()
    }

    /// Packets left.
    pub fn remaining(&self) -> usize {
        self.packets.len()
    }

    fn diverge(&mut self, message: String) -> Error {
        self.diverged = true;
        Error::Target(format!(
            "replay diverged at packet {}: {message}",
            self.position + 1
        ))
    }
}

impl DapTransport for Replay {
    fn write_packet(&mut self, packet: &[u8]) -> Result<()> {
        if self.diverged {
            return Err(Error::Transport("replay already diverged".into()));
        }
        match self.packets.pop_front() {
            Some(Packet::Command(expected)) if expected == packet => {
                self.position += 1;
                Ok(())
            }
            Some(Packet::Command(expected)) => Err(self.diverge(format!(
                "the recording has command `{}` but the code sent `{}`",
                hex(&expected),
                hex(packet)
            ))),
            Some(Packet::Response(_)) => Err(self.diverge(format!(
                "the recording expects a response to be read, but the code sent `{}`",
                hex(packet)
            ))),
            None => Err(self.diverge(format!(
                "the recording has ended, but the code sent `{}`",
                hex(packet)
            ))),
        }
    }

    fn read_packet(&mut self, buf: &mut [u8]) -> Result<usize> {
        if self.diverged {
            return Err(Error::Transport("replay already diverged".into()));
        }
        match self.packets.pop_front() {
            Some(Packet::Response(bytes)) => {
                self.position += 1;
                buf.get_mut(..bytes.len())
                    .ok_or_else(|| Error::Transport("recorded response too long".into()))?
                    .copy_from_slice(&bytes);
                Ok(bytes.len())
            }
            other => {
                let what = match other {
                    Some(Packet::Command(b)) => {
                        format!("the recording sends command `{}` next", hex(&b))
                    }
                    _ => "the recording has ended".to_owned(),
                };
                Err(self.diverge(format!("the code read a response, but {what}")))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmsis_dap::CmsisDap;
    use crate::cmsis_dap::sim::DapSim;
    use crate::sim::SimTarget;
    use crate::target::{AttachOptions, Target};
    use crate::{MemoryAccess, Probe};

    /// Attaches, reads and writes memory, and halts: the session the tests record.
    fn session<T: DapTransport>(transport: T) -> (Vec<u8>, T) {
        let probe = CmsisDap::new(transport).unwrap();
        let mut target = Target::attach(probe, &AttachOptions::default()).unwrap();
        target
            .memory()
            .unwrap()
            .write_bytes(0x2000_0000, b"recorded")
            .unwrap();
        let mut back = vec![0; 8];
        target
            .memory()
            .unwrap()
            .read_bytes(0x2000_0000, &mut back)
            .unwrap();
        target.core(0).unwrap().halt().unwrap();
        (back, target.into_probe().into_transport())
    }

    fn record() -> String {
        let sim = DapSim::new(SimTarget::new(), 64, 2);
        let recorder = Recorder::new(sim, Vec::new(), &["simulated target"]).unwrap();
        let (back, recorder) = session(recorder);
        assert_eq!(back, b"recorded");
        String::from_utf8(recorder.into_parts().1).unwrap()
    }

    #[test]
    fn recordings_replay_without_the_probe() {
        let text = record();
        let recording = Recording::parse(&text).unwrap();
        assert_eq!(recording.comments, ["simulated target"]);
        assert_eq!(recording.to_text(), text, "the text format round-trips");
        let (back, replay) = session(Replay::new(recording));
        assert_eq!(back, b"recorded");
        assert!(replay.is_finished(), "{} packets left", replay.remaining());
    }

    #[test]
    fn a_different_command_is_reported() {
        let text = record();
        let mut replay = Replay::new(Recording::parse(&text).unwrap());
        let mut dap = CmsisDap::new(&mut replay).unwrap();
        // The recorded session connects SWD next; asking for JTAG diverges.
        let err = dap.connect(dseg_proto::Wire::Jtag).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("replay diverged"), "{message}");
        assert!(message.contains("02 01"), "{message}");
    }

    #[test]
    fn headers_are_checked() {
        assert!(Recording::parse("> 00\n").is_err());
        assert!(Recording::parse("# dseg-recording 1\n> zz\n").is_err());
    }
}
