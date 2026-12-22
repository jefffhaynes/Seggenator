//! Server for the project's own wire protocol (`dseg-proto`) on the vendor interface.
//!
//! Frames can be longer than a USB packet: a request is complete once its header and
//! `payload_len` bytes have arrived. Responses go out as one bulk transfer, ended by a
//! short packet (or a zero-length packet when the length is a multiple of 512).

use dseg_proto::{
    Ack, Capabilities, FirmwareVersion, HEADER_LEN, Header, ProbeInfo, ReadValues, Request,
    Response, Status, TransferResult, Wire,
};

use crate::board::NRST_DRIVE;
use crate::power;
use crate::probe::{self, Mode, Op, Probe};

/// Largest frame accepted or sent.
pub const MAX_FRAME_LEN: usize = 2048;
/// Most reads one Transfer response can carry.
const MAX_READS: usize = (MAX_FRAME_LEN - HEADER_LEN - 5) / 4;

/// Reassembles request frames from USB packets.
pub struct FrameBuffer {
    buf: [u8; MAX_FRAME_LEN],
    len: usize,
}

impl Default for FrameBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameBuffer {
    /// Empty.
    pub const fn new() -> Self {
        Self {
            buf: [0; MAX_FRAME_LEN],
            len: 0,
        }
    }

    /// Appends a packet. Returns the complete frame once one is, and starts over after it.
    /// A frame that would overflow the buffer is dropped.
    pub fn push(&mut self, packet: &[u8]) -> Option<&[u8]> {
        if self.len + packet.len() > MAX_FRAME_LEN {
            self.len = 0;
            return None;
        }
        self.buf[self.len..self.len + packet.len()].copy_from_slice(packet);
        self.len += packet.len();
        if self.len < HEADER_LEN {
            return None;
        }
        let payload = usize::from(u16::from_le_bytes([self.buf[6], self.buf[7]]));
        let total = HEADER_LEN + payload;
        if total > MAX_FRAME_LEN {
            self.len = 0;
            return None;
        }
        if self.len < total {
            return None;
        }
        // Anything after the frame in the same packet is a protocol error; drop it.
        self.len = 0;
        Some(&self.buf[..total])
    }
}

/// Handles one request frame; returns the response length in `out` (0 if the frame was
/// too broken to answer).
pub fn handle(probe: &mut Probe, frame: &[u8], out: &mut [u8]) -> usize {
    static mut READS: [u32; MAX_READS] = [0; MAX_READS];

    let (tag, request) = match Request::decode(frame) {
        Ok(decoded) => decoded,
        Err(_) => {
            // Answer with the header's command and tag if they can be read at all.
            return match Header::split(frame) {
                Ok((header, _)) => Response::Failed(Status::Malformed)
                    .encode(header.command, header.tag, out)
                    .unwrap_or(0),
                Err(_) => 0,
            };
        }
    };
    let command = request.command();

    let response = match request {
        Request::Info => Response::Info(ProbeInfo {
            firmware: FirmwareVersion {
                major: parse_version(env!("CARGO_PKG_VERSION_MAJOR")),
                minor: parse_version(env!("CARGO_PKG_VERSION_MINOR")),
                patch: parse_version(env!("CARGO_PKG_VERSION_PATCH")),
            },
            capabilities: Capabilities(
                Capabilities::SWD.0
                    | Capabilities::JTAG.0
                    | Capabilities::SWO.0
                    | Capabilities::TARGET_POWER.0
                    | Capabilities::VOLTAGE_SENSE.0,
            ),
            max_frame_len: MAX_FRAME_LEN as u16,
        }),
        Request::SetClock { hz } => Response::Clock {
            hz: probe.set_clock(hz),
        },
        Request::Connect { wire } => {
            probe.connect(match wire {
                Wire::Swd => Mode::Swd,
                Wire::Jtag => Mode::Jtag,
            });
            Response::Done
        }
        Request::Disconnect => {
            probe.disconnect();
            Response::Done
        }
        Request::SwjSequence { bit_count, bits } => match probe.mode() {
            Mode::Off => Response::Failed(Status::NotConnected),
            Mode::Swd => {
                probe.swd.sequence(bits, usize::from(bit_count));
                Response::Done
            }
            Mode::Jtag => {
                let mut left = usize::from(bit_count);
                for chunk in bits.chunks(4) {
                    let mut word = 0u32;
                    for (j, b) in chunk.iter().enumerate() {
                        word |= u32::from(*b) << (8 * j);
                    }
                    let n = left.min(32);
                    probe.jtag.tms_sequence(word, n as u32);
                    left -= n;
                }
                Response::Done
            }
        },
        Request::Transfer(ops) => {
            if probe.mode() == Mode::Off {
                Response::Failed(Status::NotConnected)
            } else if ops.read_count() > MAX_READS {
                Response::Failed(Status::Malformed)
            } else {
                // SAFETY: only this function touches READS, and it isn't reentrant (it runs
                // in the one task that serves the native interface).
                let reads = unsafe { &mut *core::ptr::addr_of_mut!(READS) };
                let mut n = 0;
                let batch = ops.iter().map(|op| {
                    let mut request = op.address & 0x0C;
                    if op.port == dseg_proto::Port::Ap {
                        request |= probe::REQ_APNDP;
                    }
                    let data = match op.access {
                        dseg_proto::Access::Read => {
                            request |= probe::REQ_RNW;
                            0
                        }
                        dseg_proto::Access::Write(value) => value,
                    };
                    Op { request, data }
                });
                let result = probe.run_batch(batch, |value| {
                    if n < MAX_READS {
                        reads[n] = value;
                        n += 1;
                    }
                });
                Response::Transfer(TransferResult {
                    completed: result.completed,
                    ack: match result.ack {
                        probe::Ack::Ok => Ack::Ok,
                        probe::Ack::Wait => Ack::Wait,
                        probe::Ack::Fault => Ack::Fault,
                        probe::Ack::ParityError => Ack::ParityError,
                        probe::Ack::NoResponse | probe::Ack::Mismatch => Ack::NoResponse,
                    },
                    reads: ReadValues::List(&reads[..n]),
                })
            }
        }
        Request::SetReset { asserted } => {
            // Q4 pulls nRESET low while PC8 is high.
            NRST_DRIVE.set(asserted);
            Response::Done
        }
        Request::ReadVoltage => Response::Voltage {
            millivolts: power::vtref_mv(),
        },
    };

    match response.encode(command, tag, out) {
        Ok(n) => n,
        Err(_) => Response::Failed(Status::Internal)
            .encode(command, tag, out)
            .unwrap_or(0),
    }
}

/// Parses one component of the crate version at compile time's `env!` strings.
fn parse_version(s: &str) -> u8 {
    s.bytes().fold(0u8, |acc, b| {
        acc.wrapping_mul(10).wrapping_add(b.wrapping_sub(b'0'))
    })
}
