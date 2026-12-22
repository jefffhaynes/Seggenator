//! Requests from the host to the probe.

use crate::codec::Reader;
use crate::{Command, Error, Header, Status, TransferOps, write_frame};

/// Debug wire protocol selected by [`Request::Connect`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Wire {
    /// Serial Wire Debug.
    Swd = 1,
    /// IEEE 1149.1 JTAG.
    Jtag = 2,
}

impl TryFrom<u8> for Wire {
    type Error = Error;

    fn try_from(value: u8) -> Result<Self, Error> {
        match value {
            1 => Ok(Wire::Swd),
            2 => Ok(Wire::Jtag),
            _ => Err(Error::InvalidField),
        }
    }
}

/// A request frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request<'a> {
    /// See [`Command::Info`].
    Info,
    /// See [`Command::SetClock`].
    SetClock {
        /// Requested clock in hertz.
        hz: u32,
    },
    /// See [`Command::Connect`].
    Connect {
        /// Protocol to use.
        wire: Wire,
    },
    /// See [`Command::Disconnect`].
    Disconnect,
    /// See [`Command::SwjSequence`]. Bits are sent least significant bit of `bits[0]` first.
    SwjSequence {
        /// Number of bits to send, at least 1.
        bit_count: u16,
        /// The bits, `bit_count.div_ceil(8)` bytes.
        bits: &'a [u8],
    },
    /// See [`Command::Transfer`].
    Transfer(TransferOps<'a>),
    /// See [`Command::SetReset`].
    SetReset {
        /// `true` drives the reset line low, `false` releases it.
        asserted: bool,
    },
    /// See [`Command::ReadVoltage`].
    ReadVoltage,
}

impl<'a> Request<'a> {
    /// The command this request carries.
    pub fn command(&self) -> Command {
        match self {
            Request::Info => Command::Info,
            Request::SetClock { .. } => Command::SetClock,
            Request::Connect { .. } => Command::Connect,
            Request::Disconnect => Command::Disconnect,
            Request::SwjSequence { .. } => Command::SwjSequence,
            Request::Transfer(_) => Command::Transfer,
            Request::SetReset { .. } => Command::SetReset,
            Request::ReadVoltage => Command::ReadVoltage,
        }
    }

    /// Encodes the request into `buf` and returns the frame length.
    pub fn encode(&self, tag: u16, buf: &mut [u8]) -> Result<usize, Error> {
        write_frame(buf, self.command(), Status::Ok, tag, |w| match self {
            Request::Info | Request::Disconnect | Request::ReadVoltage => Ok(()),
            Request::SetClock { hz } => w.u32(*hz),
            Request::Connect { wire } => w.u8(*wire as u8),
            Request::SwjSequence { bit_count, bits } => {
                check_sequence(*bit_count, bits.len())?;
                w.u16(*bit_count)?;
                w.bytes(bits)
            }
            Request::Transfer(ops) => ops.write(w),
            Request::SetReset { asserted } => w.u8(u8::from(*asserted)),
        })
    }

    /// Decodes a request frame and returns its tag with the request.
    pub fn decode(frame: &'a [u8]) -> Result<(u16, Request<'a>), Error> {
        let (header, payload) = Header::split(frame)?;
        if header.status != Status::Ok {
            return Err(Error::InvalidField);
        }
        let mut r = Reader::new(payload);
        let request = match header.command {
            Command::Info => Request::Info,
            Command::SetClock => Request::SetClock { hz: r.u32()? },
            Command::Connect => Request::Connect {
                wire: Wire::try_from(r.u8()?)?,
            },
            Command::Disconnect => Request::Disconnect,
            Command::SwjSequence => {
                let bit_count = r.u16()?;
                let len = usize::from(bit_count).div_ceil(8);
                let bits = r.take(len)?;
                check_sequence(bit_count, bits.len())?;
                Request::SwjSequence { bit_count, bits }
            }
            Command::Transfer => Request::Transfer(TransferOps::read(&mut r)?),
            Command::SetReset => Request::SetReset {
                asserted: match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(Error::InvalidField),
                },
            },
            Command::ReadVoltage => Request::ReadVoltage,
        };
        r.finish()?;
        Ok((header.tag, request))
    }
}

fn check_sequence(bit_count: u16, byte_len: usize) -> Result<(), Error> {
    if bit_count == 0 || usize::from(bit_count).div_ceil(8) != byte_len {
        return Err(Error::InvalidField);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TransferOp;

    fn round_trip(request: Request<'_>) {
        let mut buf = [0u8; 128];
        let n = request.encode(0x1234, &mut buf).unwrap();
        let (tag, decoded) = Request::decode(&buf[..n]).unwrap();
        assert_eq!(tag, 0x1234);
        assert_eq!(decoded, request);
    }

    #[test]
    fn every_request_round_trips() {
        let ops = [
            TransferOp::dp_read(0x0),
            TransferOp::ap_write(0x4, 0x2000_0000),
        ];
        round_trip(Request::Info);
        round_trip(Request::SetClock { hz: 4_000_000 });
        round_trip(Request::Connect { wire: Wire::Swd });
        round_trip(Request::Connect { wire: Wire::Jtag });
        round_trip(Request::Disconnect);
        round_trip(Request::SwjSequence {
            bit_count: 16,
            bits: &[0x9E, 0xE7],
        });
        round_trip(Request::SwjSequence {
            bit_count: 51,
            bits: &[0xFF; 7],
        });
        round_trip(Request::Transfer(TransferOps::List(&ops)));
        round_trip(Request::SetReset { asserted: true });
        round_trip(Request::ReadVoltage);
    }

    #[test]
    fn sequence_length_must_match_bit_count() {
        let mut buf = [0u8; 32];
        let bad = Request::SwjSequence {
            bit_count: 9,
            bits: &[0xFF],
        };
        assert_eq!(bad.encode(0, &mut buf), Err(Error::InvalidField));
        let empty = Request::SwjSequence {
            bit_count: 0,
            bits: &[],
        };
        assert_eq!(empty.encode(0, &mut buf), Err(Error::InvalidField));
    }

    #[test]
    fn trailing_payload_bytes_are_rejected() {
        let mut buf = [0u8; 32];
        let n = Request::SetClock { hz: 1 }.encode(0, &mut buf).unwrap();
        // Claim one extra payload byte.
        buf[6] += 1;
        assert_eq!(Request::decode(&buf[..n + 1]), Err(Error::TrailingBytes));
    }
}
