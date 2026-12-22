//! Responses from the probe to the host.

use core::ops::BitOr;

use crate::codec::Reader;
use crate::{Command, Error, Header, Status, TransferResult, write_frame};

/// Optional probe features, reported by [`Response::Info`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Capabilities(pub u32);

impl Capabilities {
    /// Serial Wire Debug.
    pub const SWD: Self = Self(1 << 0);
    /// JTAG.
    pub const JTAG: Self = Self(1 << 1);
    /// Serial Wire Output trace capture.
    pub const SWO: Self = Self(1 << 2);
    /// Switchable power to the target.
    pub const TARGET_POWER: Self = Self(1 << 3);
    /// Target reference voltage measurement.
    pub const VOLTAGE_SENSE: Self = Self(1 << 4);

    /// Whether every flag in `other` is set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for Capabilities {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// Probe firmware version.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FirmwareVersion {
    /// Major version.
    pub major: u8,
    /// Minor version.
    pub minor: u8,
    /// Patch version.
    pub patch: u8,
}

/// Answer to [`Command::Info`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeInfo {
    /// Firmware version.
    pub firmware: FirmwareVersion,
    /// Optional features.
    pub capabilities: Capabilities,
    /// Largest request frame, header included, the probe accepts.
    pub max_frame_len: u16,
}

/// A response frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response<'a> {
    /// Answer to [`Command::Info`].
    Info(ProbeInfo),
    /// Answer to [`Command::SetClock`].
    Clock {
        /// Clock the probe actually uses, in hertz.
        hz: u32,
    },
    /// Answer to commands that return nothing: [`Command::Connect`], [`Command::Disconnect`],
    /// [`Command::SwjSequence`] and [`Command::SetReset`].
    Done,
    /// Answer to [`Command::Transfer`].
    Transfer(TransferResult<'a>),
    /// Answer to [`Command::ReadVoltage`].
    Voltage {
        /// Target reference voltage in millivolts.
        millivolts: u16,
    },
    /// The request failed; never carries [`Status::Ok`].
    Failed(Status),
}

impl<'a> Response<'a> {
    /// Whether this response is a valid answer to `command`.
    pub fn answers(&self, command: Command) -> bool {
        matches!(
            (self, command),
            (Response::Failed(_), _)
                | (Response::Info(_), Command::Info)
                | (Response::Clock { .. }, Command::SetClock)
                | (Response::Transfer(_), Command::Transfer)
                | (Response::Voltage { .. }, Command::ReadVoltage)
                | (
                    Response::Done,
                    Command::Connect
                        | Command::Disconnect
                        | Command::SwjSequence
                        | Command::SetReset
                )
        )
    }

    /// Encodes the response to `command` into `buf` and returns the frame length.
    pub fn encode(&self, command: Command, tag: u16, buf: &mut [u8]) -> Result<usize, Error> {
        if !self.answers(command) {
            return Err(Error::ResponseMismatch);
        }
        let status = match self {
            Response::Failed(Status::Ok) => return Err(Error::InvalidField),
            Response::Failed(status) => *status,
            _ => Status::Ok,
        };
        write_frame(buf, command, status, tag, |w| match self {
            Response::Done | Response::Failed(_) => Ok(()),
            Response::Info(info) => {
                w.u8(info.firmware.major)?;
                w.u8(info.firmware.minor)?;
                w.u8(info.firmware.patch)?;
                w.u8(0)?;
                w.u32(info.capabilities.0)?;
                w.u16(info.max_frame_len)
            }
            Response::Clock { hz } => w.u32(*hz),
            Response::Transfer(result) => result.write(w),
            Response::Voltage { millivolts } => w.u16(*millivolts),
        })
    }

    /// Decodes a response frame and returns its header with the response.
    pub fn decode(frame: &'a [u8]) -> Result<(Header, Response<'a>), Error> {
        let (header, payload) = Header::split(frame)?;
        let mut r = Reader::new(payload);
        let response = if header.status != Status::Ok {
            Response::Failed(header.status)
        } else {
            match header.command {
                Command::Info => {
                    let firmware = FirmwareVersion {
                        major: r.u8()?,
                        minor: r.u8()?,
                        patch: r.u8()?,
                    };
                    if r.u8()? != 0 {
                        return Err(Error::InvalidField);
                    }
                    let capabilities = Capabilities(r.u32()?);
                    let max_frame_len = r.u16()?;
                    Response::Info(ProbeInfo {
                        firmware,
                        capabilities,
                        max_frame_len,
                    })
                }
                Command::SetClock => Response::Clock { hz: r.u32()? },
                Command::Transfer => Response::Transfer(TransferResult::read(&mut r)?),
                Command::ReadVoltage => Response::Voltage {
                    millivolts: r.u16()?,
                },
                Command::Connect
                | Command::Disconnect
                | Command::SwjSequence
                | Command::SetReset => Response::Done,
            }
        };
        r.finish()?;
        Ok((header, response))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Ack, ReadValues};

    fn round_trip(command: Command, response: Response<'_>) {
        let mut buf = [0u8; 128];
        let n = response.encode(command, 0xA5A5, &mut buf).unwrap();
        let (header, decoded) = Response::decode(&buf[..n]).unwrap();
        assert_eq!(header.command, command);
        assert_eq!(header.tag, 0xA5A5);
        assert_eq!(decoded, response);
    }

    #[test]
    fn every_response_round_trips() {
        let info = ProbeInfo {
            firmware: FirmwareVersion {
                major: 0,
                minor: 1,
                patch: 2,
            },
            capabilities: Capabilities::SWD | Capabilities::VOLTAGE_SENSE,
            max_frame_len: 1024,
        };
        let reads = [0x2BA0_1477];
        round_trip(Command::Info, Response::Info(info));
        round_trip(Command::SetClock, Response::Clock { hz: 3_900_000 });
        round_trip(Command::Connect, Response::Done);
        round_trip(Command::SetReset, Response::Done);
        round_trip(
            Command::Transfer,
            Response::Transfer(TransferResult {
                completed: 1,
                ack: Ack::Ok,
                reads: ReadValues::List(&reads),
            }),
        );
        round_trip(Command::ReadVoltage, Response::Voltage { millivolts: 3300 });
        round_trip(Command::Transfer, Response::Failed(Status::NotConnected));
    }

    #[test]
    fn mismatched_responses_are_refused() {
        let mut buf = [0u8; 32];
        assert_eq!(
            Response::Clock { hz: 1 }.encode(Command::Info, 0, &mut buf),
            Err(Error::ResponseMismatch)
        );
        assert_eq!(
            Response::Failed(Status::Ok).encode(Command::Info, 0, &mut buf),
            Err(Error::InvalidField)
        );
    }

    #[test]
    fn capabilities_contain_their_flags() {
        let caps = Capabilities::SWD | Capabilities::SWO;
        assert!(caps.contains(Capabilities::SWD));
        assert!(caps.contains(Capabilities::SWD | Capabilities::SWO));
        assert!(!caps.contains(Capabilities::JTAG));
    }
}
