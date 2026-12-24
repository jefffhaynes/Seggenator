//! Host-to-probe wire protocol.
//!
//! The host and the probe firmware exchange frames. Every request from the host gets exactly
//! one response from the probe, matched by a 16-bit tag that the probe echoes back. All
//! multi-byte fields are little-endian.
//!
//! A frame is an 8-byte [`Header`] followed by `payload_len` bytes of payload:
//!
//! | offset | size | field                                              |
//! |--------|------|----------------------------------------------------|
//! | 0      | 1    | protocol version ([`PROTOCOL_VERSION`])            |
//! | 1      | 1    | [`Command`]                                        |
//! | 2      | 1    | [`Status`] (always `Ok` in requests)               |
//! | 3      | 1    | flags, reserved, must be zero                      |
//! | 4      | 2    | tag                                                |
//! | 6      | 2    | payload length                                     |
//!
//! Requests are built and parsed with [`Request`], responses with [`Response`]. Neither
//! allocates: encoding writes into a caller-supplied buffer and decoding borrows from the
//! received frame.
//!
//! The probe's side is `NativeProtocol` in `firmware/probe`, in C++. The tests in
//! `firmware/probe/tests/end-to-end` run it against this crate.
//!
//! The central command is [`Command::Transfer`]: a batch of debug-port and access-port
//! register operations executed by the probe in one round trip. The probe hides the SWD
//! posted-read pipeline, so every read in a batch returns the value of the register it names.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod codec;
mod request;
mod response;
mod transfer;

pub use request::{Request, Wire};
pub use response::{Capabilities, FirmwareVersion, ProbeInfo, Response};
pub use transfer::{
    Access, Ack, Port, ReadValues, ReadValuesIter, TransferOp, TransferOpIter, TransferOps,
    TransferResult,
};

use codec::{Reader, Writer};

/// Version of the frame layout and command set described by this crate.
pub const PROTOCOL_VERSION: u8 = 1;

/// Size of the frame header in bytes.
pub const HEADER_LEN: usize = 8;

/// Commands understood by the probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Command {
    /// Report firmware version, capabilities and the largest frame the probe accepts.
    Info = 0x01,
    /// Set the SWD/JTAG clock; the probe answers with the frequency it actually uses.
    SetClock = 0x02,
    /// Drive the debug pins and select SWD or JTAG.
    Connect = 0x03,
    /// Release the debug pins.
    Disconnect = 0x04,
    /// Clock out a raw bit sequence on SWDIO/TMS (line resets, protocol switch sequences).
    SwjSequence = 0x05,
    /// Run a batch of debug-port and access-port register operations.
    Transfer = 0x06,
    /// Assert or release the target reset line.
    SetReset = 0x07,
    /// Measure the target reference voltage.
    ReadVoltage = 0x08,
}

impl TryFrom<u8> for Command {
    type Error = Error;

    fn try_from(value: u8) -> Result<Self, Error> {
        Ok(match value {
            0x01 => Self::Info,
            0x02 => Self::SetClock,
            0x03 => Self::Connect,
            0x04 => Self::Disconnect,
            0x05 => Self::SwjSequence,
            0x06 => Self::Transfer,
            0x07 => Self::SetReset,
            0x08 => Self::ReadVoltage,
            other => return Err(Error::UnknownCommand(other)),
        })
    }
}

/// Outcome of a request, carried in every response header.
///
/// A failed response has no payload. Errors reported by the target itself (SWD WAIT or FAULT
/// acknowledges, for instance) are not failures of the request: they are reported inside a
/// successful [`Response::Transfer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Status {
    /// The request was carried out.
    Ok = 0,
    /// The probe does not know the command.
    UnknownCommand = 1,
    /// The request payload could not be parsed.
    Malformed = 2,
    /// The probe knows the command but cannot perform it (missing hardware, for instance).
    Unsupported = 3,
    /// The command needs [`Command::Connect`] first.
    NotConnected = 4,
    /// The probe hit an internal error.
    Internal = 5,
}

impl TryFrom<u8> for Status {
    type Error = Error;

    fn try_from(value: u8) -> Result<Self, Error> {
        Ok(match value {
            0 => Self::Ok,
            1 => Self::UnknownCommand,
            2 => Self::Malformed,
            3 => Self::Unsupported,
            4 => Self::NotConnected,
            5 => Self::Internal,
            other => return Err(Error::UnknownStatus(other)),
        })
    }
}

/// Fixed-size header at the start of every frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// Command the frame carries or answers.
    pub command: Command,
    /// Outcome; always [`Status::Ok`] in requests.
    pub status: Status,
    /// Value chosen by the host and echoed by the probe.
    pub tag: u16,
    /// Number of payload bytes after the header.
    pub payload_len: u16,
}

impl Header {
    /// Parses the header at the start of `frame` and returns it with the payload it describes.
    ///
    /// Bytes after the payload are ignored, so a frame can be parsed straight out of a larger
    /// receive buffer.
    pub fn split(frame: &[u8]) -> Result<(Header, &[u8]), Error> {
        let mut r = Reader::new(frame);
        let version = r.u8()?;
        if version != PROTOCOL_VERSION {
            return Err(Error::UnsupportedVersion(version));
        }
        let command = Command::try_from(r.u8()?)?;
        let status = Status::try_from(r.u8()?)?;
        if r.u8()? != 0 {
            return Err(Error::InvalidField);
        }
        let tag = r.u16()?;
        let payload_len = r.u16()?;
        let payload = r.take(usize::from(payload_len))?;
        let header = Header {
            command,
            status,
            tag,
            payload_len,
        };
        Ok((header, payload))
    }

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Error> {
        w.u8(PROTOCOL_VERSION)?;
        w.u8(self.command as u8)?;
        w.u8(self.status as u8)?;
        w.u8(0)?;
        w.u16(self.tag)?;
        w.u16(self.payload_len)
    }
}

/// Writes a frame whose payload is produced by `payload`, filling in the length afterwards.
fn write_frame(
    buf: &mut [u8],
    command: Command,
    status: Status,
    tag: u16,
    payload: impl FnOnce(&mut Writer<'_>) -> Result<(), Error>,
) -> Result<usize, Error> {
    let mut w = Writer::new(buf);
    Header {
        command,
        status,
        tag,
        payload_len: 0,
    }
    .write(&mut w)?;
    payload(&mut w)?;
    let len = w.position() - HEADER_LEN;
    let len = u16::try_from(len).map_err(|_| Error::PayloadTooLong)?;
    w.patch_u16(6, len);
    Ok(w.position())
}

/// Errors from encoding or decoding a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The output buffer cannot hold the frame.
    BufferTooSmall,
    /// The frame ends before a field it must contain.
    Truncated,
    /// The payload has bytes left over after its last field.
    TrailingBytes,
    /// The payload does not fit the 16-bit length field.
    PayloadTooLong,
    /// The frame uses a protocol version this crate does not implement.
    UnsupportedVersion(u8),
    /// The command byte is not a known [`Command`].
    UnknownCommand(u8),
    /// The status byte is not a known [`Status`].
    UnknownStatus(u8),
    /// A field holds a value outside its allowed range.
    InvalidField,
    /// The response does not belong to the command it was encoded for.
    ResponseMismatch,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::BufferTooSmall => f.write_str("output buffer too small for frame"),
            Error::Truncated => f.write_str("frame truncated"),
            Error::TrailingBytes => f.write_str("unexpected bytes after payload"),
            Error::PayloadTooLong => f.write_str("payload longer than 65535 bytes"),
            Error::UnsupportedVersion(v) => write!(f, "unsupported protocol version {v}"),
            Error::UnknownCommand(c) => write!(f, "unknown command {c:#04x}"),
            Error::UnknownStatus(s) => write!(f, "unknown status {s}"),
            Error::InvalidField => f.write_str("field value out of range"),
            Error::ResponseMismatch => f.write_str("response does not match command"),
        }
    }
}

impl core::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_layout_is_fixed() {
        let mut buf = [0u8; 16];
        let n = Request::SetClock { hz: 0x0102_0304 }
            .encode(0xBEEF, &mut buf)
            .unwrap();
        assert_eq!(n, HEADER_LEN + 4);
        assert_eq!(
            &buf[..n],
            &[1, 0x02, 0, 0, 0xEF, 0xBE, 4, 0, 0x04, 0x03, 0x02, 0x01]
        );
    }

    #[test]
    fn split_ignores_bytes_after_the_frame() {
        let mut buf = [0xAAu8; 32];
        let n = Request::Info.encode(7, &mut buf).unwrap();
        let (header, payload) = Header::split(&buf).unwrap();
        assert_eq!(n, HEADER_LEN);
        assert_eq!(header.tag, 7);
        assert!(payload.is_empty());
    }

    #[test]
    fn split_rejects_bad_headers() {
        let good = [1u8, 0x01, 0, 0, 0, 0, 0, 0];
        assert!(Header::split(&good).is_ok());

        let mut bad_version = good;
        bad_version[0] = 9;
        assert_eq!(
            Header::split(&bad_version),
            Err(Error::UnsupportedVersion(9))
        );

        let mut bad_command = good;
        bad_command[1] = 0x7F;
        assert_eq!(
            Header::split(&bad_command),
            Err(Error::UnknownCommand(0x7F))
        );

        let mut bad_flags = good;
        bad_flags[3] = 1;
        assert_eq!(Header::split(&bad_flags), Err(Error::InvalidField));

        let mut long_payload = good;
        long_payload[6] = 4;
        assert_eq!(Header::split(&long_payload), Err(Error::Truncated));

        assert_eq!(Header::split(&good[..5]), Err(Error::Truncated));
    }

    #[test]
    fn encode_reports_small_buffers() {
        let mut buf = [0u8; HEADER_LEN + 3];
        assert_eq!(
            Request::SetClock { hz: 1 }.encode(0, &mut buf),
            Err(Error::BufferTooSmall)
        );
    }
}
