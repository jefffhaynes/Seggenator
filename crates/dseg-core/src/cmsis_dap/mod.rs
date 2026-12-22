//! CMSIS-DAP: Arm's standard debug probe protocol, implemented from the specification.
//!
//! The host sends command packets and the probe answers each with one response packet
//! that starts with the command's id. CMSIS-DAP v2 carries the packets on a pair of USB
//! bulk endpoints ([`crate::usb_dap`]); this module only builds and parses packets, over
//! any [`DapTransport`].
//!
//! [`CmsisDap`] implements [`Probe`] with these commands:
//!
//! | command               | used for                                         |
//! |-----------------------|--------------------------------------------------|
//! | `DAP_Info`            | packet size and count, capabilities, versions    |
//! | `DAP_HostStatus`      | the probe's "connected" LED                      |
//! | `DAP_Connect`         | selecting SWD                                    |
//! | `DAP_Disconnect`      | releasing the pins                               |
//! | `DAP_TransferConfigure` | WAIT retries                                   |
//! | `DAP_SWD_Configure`   | turnaround period                                |
//! | `DAP_Transfer`        | batches of DP and AP register operations         |
//! | `DAP_SWJ_Clock`       | the SWD clock                                    |
//! | `DAP_SWJ_Sequence`    | line resets and switching sequences              |
//! | `DAP_SWJ_Pins`        | the reset line                                   |
//! | `DAP_SWD_Sequence`    | `TARGETSEL` writes on multi-drop buses           |
//!
//! Transfer batches are split to fit the probe's packet size and the 255-transfer limit,
//! and up to the probe's packet count are sent before the first response is read, so a
//! long memory read costs one round trip per packet-count packets, not one per packet.
//! The probe firmware handles posted AP reads, so every read returns its own register's
//! value, as [`Probe::transfer`] requires.

use std::collections::VecDeque;

use dseg_proto::{Access, Ack, Capabilities, FirmwareVersion, Port, ProbeInfo, TransferOp, Wire};

use crate::jtag::{JtagRun, bit, bit_slice, set_bit};
use crate::probe::ProbeDetails;
use crate::{Error, Probe, Result};

pub mod sim;

/// Moves CMSIS-DAP packets between the host and a probe.
///
/// Writes and reads are separate so that several commands can be in flight at once; the
/// probe answers them in order.
pub trait DapTransport {
    /// Sends one command packet.
    fn write_packet(&mut self, packet: &[u8]) -> Result<()>;

    /// Receives one response packet into `buf` and returns its length.
    fn read_packet(&mut self, buf: &mut [u8]) -> Result<usize>;
}

impl<T: DapTransport + ?Sized> DapTransport for &mut T {
    fn write_packet(&mut self, packet: &[u8]) -> Result<()> {
        (**self).write_packet(packet)
    }
    fn read_packet(&mut self, buf: &mut [u8]) -> Result<usize> {
        (**self).read_packet(buf)
    }
}

impl<T: DapTransport + ?Sized> DapTransport for Box<T> {
    fn write_packet(&mut self, packet: &[u8]) -> Result<()> {
        (**self).write_packet(packet)
    }
    fn read_packet(&mut self, buf: &mut [u8]) -> Result<usize> {
        (**self).read_packet(buf)
    }
}

/// Command ids.
#[allow(missing_docs)]
pub mod id {
    pub const INFO: u8 = 0x00;
    pub const HOST_STATUS: u8 = 0x01;
    pub const CONNECT: u8 = 0x02;
    pub const DISCONNECT: u8 = 0x03;
    pub const TRANSFER_CONFIGURE: u8 = 0x04;
    pub const TRANSFER: u8 = 0x05;
    pub const TRANSFER_BLOCK: u8 = 0x06;
    pub const TRANSFER_ABORT: u8 = 0x07;
    pub const WRITE_ABORT: u8 = 0x08;
    pub const DELAY: u8 = 0x09;
    pub const RESET_TARGET: u8 = 0x0A;
    pub const SWJ_PINS: u8 = 0x10;
    pub const SWJ_CLOCK: u8 = 0x11;
    pub const SWJ_SEQUENCE: u8 = 0x12;
    pub const SWD_CONFIGURE: u8 = 0x13;
    pub const JTAG_SEQUENCE: u8 = 0x14;
    pub const SWD_SEQUENCE: u8 = 0x1D;
}

/// `DAP_Info` ids.
#[allow(missing_docs)]
pub mod info {
    pub const VENDOR: u8 = 0x01;
    pub const PRODUCT: u8 = 0x02;
    pub const SERIAL_NUMBER: u8 = 0x03;
    pub const PROTOCOL_VERSION: u8 = 0x04;
    pub const TARGET_DEVICE_VENDOR: u8 = 0x05;
    pub const TARGET_DEVICE_NAME: u8 = 0x06;
    pub const TARGET_BOARD_VENDOR: u8 = 0x07;
    pub const TARGET_BOARD_NAME: u8 = 0x08;
    pub const FIRMWARE_VERSION: u8 = 0x09;
    pub const CAPABILITIES: u8 = 0xF0;
    pub const TIMESTAMP_CLOCK: u8 = 0xF1;
    pub const SWO_BUFFER_SIZE: u8 = 0xFD;
    pub const PACKET_COUNT: u8 = 0xFE;
    pub const PACKET_SIZE: u8 = 0xFF;
}

/// `DAP_OK`.
const DAP_OK: u8 = 0x00;

/// `DAP_Transfer` request bits.
const REQ_APNDP: u8 = 1 << 0;
const REQ_RNW: u8 = 1 << 1;

/// `DAP_Transfer` response bits beyond the 3-bit acknowledge.
const RESP_PROTOCOL_ERROR: u8 = 1 << 3;

/// `DAP_SWJ_Pins` bit of nRESET.
const PIN_NRESET: u8 = 1 << 7;

/// `DAP_SWD_Sequence` info byte: the sequence reads SWDIO instead of driving it. The low
/// six bits hold the clock count, 64 written as 0.
const SEQ_INPUT: u8 = 1 << 7;

/// The SWD request byte of a `TARGETSEL` write, least significant bit first: start 1,
/// APnDP 0, RnW 0, A[2:3] 0b11, parity 0, stop 0, park 1.
const TARGETSEL_REQUEST: u8 = 0x99;

/// Most TCK cycles one sequence of `DAP_JTAG_Sequence` clocks.
const MAX_JTAG_SEQUENCE_CYCLES: usize = 64;

/// `DAP_JTAG_Sequence` sequence info: TMS high.
const JTAG_SEQ_TMS: u8 = 1 << 6;

/// `DAP_JTAG_Sequence` sequence info: capture TDO.
const JTAG_SEQ_TDO: u8 = 1 << 7;

/// Most transfers one `DAP_Transfer` command can carry.
const MAX_TRANSFERS: usize = 255;

/// WAIT retries the probe makes before giving up on a transfer.
const WAIT_RETRIES: u16 = 0x0FFF;

/// Capabilities from `DAP_Info`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DapCapabilities(pub u16);

impl DapCapabilities {
    /// SWD is implemented.
    pub fn swd(self) -> bool {
        self.0 & (1 << 0) != 0
    }
    /// JTAG is implemented.
    pub fn jtag(self) -> bool {
        self.0 & (1 << 1) != 0
    }
    /// SWO capture in UART mode.
    pub fn swo_uart(self) -> bool {
        self.0 & (1 << 2) != 0
    }
    /// SWO capture in Manchester mode.
    pub fn swo_manchester(self) -> bool {
        self.0 & (1 << 3) != 0
    }
    /// `DAP_ExecuteCommands` and `DAP_QueueCommands`.
    pub fn atomic_commands(self) -> bool {
        self.0 & (1 << 4) != 0
    }
    /// SWO streaming on its own endpoint.
    pub fn swo_streaming(self) -> bool {
        self.0 & (1 << 6) != 0
    }
    /// UART communication port.
    pub fn uart(self) -> bool {
        self.0 & (1 << 7) != 0
    }
}

/// A CMSIS-DAP probe over a [`DapTransport`].
#[derive(Debug)]
pub struct CmsisDap<T> {
    transport: T,
    packet_size: usize,
    packet_count: usize,
    capabilities: DapCapabilities,
    protocol_version: Option<String>,
    firmware_version: Option<String>,
    product: Option<String>,
    serial_number: Option<String>,
    connected: Option<Wire>,
    clock_hz: u32,
    /// Whether the probe implements `DAP_SWD_Sequence`; `None` until it was first tried.
    swd_sequence: Option<bool>,
    rx: Vec<u8>,
}

/// Packet size assumed until the probe reports its own: the full-speed USB size every
/// probe supports.
const DEFAULT_PACKET_SIZE: usize = 64;

impl<T: DapTransport> CmsisDap<T> {
    /// Opens the protocol on `transport`: reads the packet size and count, the
    /// capabilities and the version strings.
    pub fn new(transport: T) -> Result<Self> {
        let mut dap = Self {
            transport,
            packet_size: DEFAULT_PACKET_SIZE,
            packet_count: 1,
            capabilities: DapCapabilities::default(),
            protocol_version: None,
            firmware_version: None,
            product: None,
            serial_number: None,
            connected: None,
            clock_hz: 1_000_000,
            swd_sequence: None,
            rx: vec![0; 1024],
        };
        if let Some(size) = dap.info_u16(info::PACKET_SIZE)? {
            dap.packet_size = usize::from(size).clamp(DEFAULT_PACKET_SIZE, 1024);
            dap.rx.resize(dap.packet_size.max(1024), 0);
        }
        if let Some(count) = dap.info_u8(info::PACKET_COUNT)? {
            dap.packet_count = usize::from(count).max(1);
        }
        let caps = dap.info_bytes(info::CAPABILITIES)?;
        dap.capabilities = DapCapabilities(match caps.as_slice() {
            [] => 0,
            [a] => u16::from(*a),
            [a, b, ..] => u16::from_le_bytes([*a, *b]),
        });
        dap.protocol_version = dap.info_string(info::PROTOCOL_VERSION)?;
        dap.firmware_version = dap.info_string(info::FIRMWARE_VERSION)?;
        dap.product = dap.info_string(info::PRODUCT)?;
        dap.serial_number = dap.info_string(info::SERIAL_NUMBER)?;
        Ok(dap)
    }

    /// The transport.
    pub fn transport(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Returns the transport.
    pub fn into_transport(self) -> T {
        self.transport
    }

    /// Largest packet the probe accepts.
    pub fn packet_size(&self) -> usize {
        self.packet_size
    }

    /// Packets the probe can buffer.
    pub fn packet_count(&self) -> usize {
        self.packet_count
    }

    /// What the probe implements.
    pub fn capabilities(&self) -> DapCapabilities {
        self.capabilities
    }

    /// The CMSIS-DAP protocol version the probe reports, such as `2.1.0`.
    pub fn protocol_version(&self) -> Option<&str> {
        self.protocol_version.as_deref()
    }

    /// Sends one command and returns its response, checking that it answers the command.
    pub fn command(&mut self, request: &[u8]) -> Result<Vec<u8>> {
        self.transport.write_packet(request)?;
        let n = self.read_response(request[0])?;
        Ok(self.rx[..n].to_vec())
    }

    fn read_response(&mut self, command: u8) -> Result<usize> {
        let n = self.transport.read_packet(&mut self.rx)?;
        match self.rx[..n].first() {
            Some(&c) if c == command => Ok(n),
            Some(&0xFF) => Err(Error::Unsupported(
                "the probe does not implement this CMSIS-DAP command",
            )),
            Some(_) => Err(Error::UnexpectedResponse {
                what: "a response to a different CMSIS-DAP command",
            }),
            None => Err(Error::UnexpectedResponse {
                what: "an empty CMSIS-DAP response",
            }),
        }
    }

    /// Sends a command whose response is a single status byte, and checks it.
    fn command_ok(&mut self, request: &[u8], what: &'static str) -> Result<()> {
        let response = self.command(request)?;
        match response.get(1) {
            Some(&DAP_OK) => Ok(()),
            _ => Err(Error::Target(format!("the probe refused {what}"))),
        }
    }

    /// Raw `DAP_Info` answer bytes.
    pub fn info_bytes(&mut self, id: u8) -> Result<Vec<u8>> {
        let response = self.command(&[id::INFO, id])?;
        let len = usize::from(*response.get(1).unwrap_or(&0));
        response
            .get(2..2 + len)
            .map(<[u8]>::to_vec)
            .ok_or(Error::UnexpectedResponse {
                what: "a DAP_Info answer longer than its packet",
            })
    }

    /// A `DAP_Info` string, or `None` when the probe has none.
    pub fn info_string(&mut self, id: u8) -> Result<Option<String>> {
        let bytes = self.info_bytes(id)?;
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim_end_matches('\0').trim();
        Ok((!text.is_empty()).then(|| text.to_owned()))
    }

    fn info_u8(&mut self, id: u8) -> Result<Option<u8>> {
        Ok(self.info_bytes(id)?.first().copied())
    }

    fn info_u16(&mut self, id: u8) -> Result<Option<u16>> {
        Ok(match self.info_bytes(id)?.as_slice() {
            [a, b, ..] => Some(u16::from_le_bytes([*a, *b])),
            _ => None,
        })
    }

    /// Turns the probe's "connected" LED on or off.
    pub fn set_connected_led(&mut self, on: bool) -> Result<()> {
        self.command(&[id::HOST_STATUS, 0, u8::from(on)]).map(drop)
    }

    /// Splits `ops` into `DAP_Transfer` commands that fit one packet each way.
    fn chunks(&self, ops: &[TransferOp]) -> Vec<std::ops::Range<usize>> {
        let mut chunks = Vec::new();
        let mut start = 0;
        while start < ops.len() {
            let mut request = 3;
            let mut response = 3;
            let mut end = start;
            while end < ops.len() && end - start < MAX_TRANSFERS {
                let (req, resp) = if ops[end].is_read() { (1, 4) } else { (5, 0) };
                if request + req > self.packet_size || response + resp > self.packet_size {
                    break;
                }
                request += req;
                response += resp;
                end += 1;
            }
            chunks.push(start..end);
            start = end;
        }
        chunks
    }

    fn encode_transfer(ops: &[TransferOp]) -> Vec<u8> {
        let mut packet = Vec::with_capacity(3 + 5 * ops.len());
        packet.extend_from_slice(&[id::TRANSFER, 0, ops.len() as u8]);
        for op in ops {
            let mut request = op.address & 0x0C;
            if op.port == Port::Ap {
                request |= REQ_APNDP;
            }
            match op.access {
                Access::Read => packet.push(request | REQ_RNW),
                Access::Write(value) => {
                    packet.push(request);
                    packet.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
        packet
    }

    /// Decodes a `DAP_Transfer` response for `ops`, appending the values read. Returns how
    /// many transfers completed and the acknowledge of the last one.
    fn decode_transfer(
        &self,
        response: &[u8],
        ops: &[TransferOp],
        reads: &mut Vec<u32>,
    ) -> Result<(usize, Ack)> {
        let [_, count, ack_bits, data @ ..] = response else {
            return Err(Error::UnexpectedResponse {
                what: "a DAP_Transfer response without its count and acknowledge",
            });
        };
        let count = usize::from(*count).min(ops.len());
        let ack = if ack_bits & RESP_PROTOCOL_ERROR != 0 {
            Ack::ParityError
        } else {
            match ack_bits & 0x7 {
                1 => Ack::Ok,
                2 => Ack::Wait,
                4 => Ack::Fault,
                _ => Ack::NoResponse,
            }
        };
        let read_count = ops[..count].iter().filter(|op| op.is_read()).count();
        if data.len() < 4 * read_count {
            return Err(Error::UnexpectedResponse {
                what: "a DAP_Transfer response with fewer values than reads",
            });
        }
        reads.extend(
            data.as_chunks::<4>()
                .0
                .iter()
                .take(read_count)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        );
        Ok((count, ack))
    }
}

impl<T: DapTransport> Probe for CmsisDap<T> {
    fn info(&mut self) -> Result<ProbeInfo> {
        let mut capabilities = Capabilities::default();
        if self.capabilities.swd() {
            capabilities = capabilities | Capabilities::SWD;
        }
        if self.capabilities.jtag() {
            capabilities = capabilities | Capabilities::JTAG;
        }
        if self.capabilities.swo_uart() || self.capabilities.swo_manchester() {
            capabilities = capabilities | Capabilities::SWO;
        }
        Ok(ProbeInfo {
            firmware: parse_version(
                self.firmware_version
                    .as_deref()
                    .or(self.protocol_version.as_deref()),
            ),
            capabilities,
            max_frame_len: u16::try_from(self.packet_size).unwrap_or(u16::MAX),
        })
    }

    fn details(&mut self) -> ProbeDetails {
        ProbeDetails {
            protocol: Some(match &self.protocol_version {
                Some(v) => format!("CMSIS-DAP {v}"),
                None => "CMSIS-DAP".into(),
            }),
            firmware: self.firmware_version.clone(),
            product: self.product.clone(),
            serial_number: self.serial_number.clone(),
        }
    }

    fn set_clock(&mut self, hz: u32) -> Result<u32> {
        let mut request = vec![id::SWJ_CLOCK];
        request.extend_from_slice(&hz.to_le_bytes());
        self.command_ok(&request, "the SWD clock")?;
        self.clock_hz = hz;
        Ok(hz)
    }

    fn connect(&mut self, wire: Wire) -> Result<()> {
        let port = match wire {
            Wire::Swd => 1,
            Wire::Jtag => 2,
        };
        if wire == Wire::Swd && !self.capabilities.swd() && self.capabilities.0 != 0 {
            return Err(Error::Unsupported("this probe does not implement SWD"));
        }
        let response = self.command(&[id::CONNECT, port])?;
        if response.get(1) != Some(&port) {
            return Err(Error::Target("the probe refused to connect".into()));
        }
        // Idle cycles 0, WAIT retries, no value-match retries.
        let retries = WAIT_RETRIES.to_le_bytes();
        self.command_ok(
            &[id::TRANSFER_CONFIGURE, 0, retries[0], retries[1], 0, 0],
            "the transfer configuration",
        )?;
        if wire == Wire::Swd {
            // One turnaround cycle, no data phase on WAIT or FAULT.
            self.command_ok(&[id::SWD_CONFIGURE, 0], "the SWD configuration")?;
        }
        // The LED is a courtesy; probes without one may refuse.
        let _ = self.set_connected_led(true);
        self.connected = Some(wire);
        Ok(())
    }

    fn disconnect(&mut self) -> Result<()> {
        let _ = self.set_connected_led(false);
        self.connected = None;
        self.command_ok(&[id::DISCONNECT], "to disconnect")
    }

    fn swj_sequence(&mut self, bit_count: u16, bits: &[u8]) -> Result<()> {
        let needed = usize::from(bit_count).div_ceil(8);
        if bits.len() < needed {
            return Err(Error::InvalidArgument(
                "sequence shorter than its bit count",
            ));
        }
        let mut sent = 0usize;
        while sent < usize::from(bit_count) {
            let n = (usize::from(bit_count) - sent).min(256);
            // Sequences are split on byte boundaries, so chunks after the first are whole
            // bytes of the caller's buffer.
            let first_byte = sent / 8;
            let mut request = vec![id::SWJ_SEQUENCE, (n % 256) as u8];
            request.extend_from_slice(&bits[first_byte..first_byte + n.div_ceil(8)]);
            self.command_ok(&request, "a SWJ sequence")?;
            sent += n;
        }
        Ok(())
    }

    fn transfer(&mut self, ops: &[TransferOp], reads: &mut Vec<u32>) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }
        let chunks = self.chunks(ops);
        let mut in_flight: VecDeque<std::ops::Range<usize>> = VecDeque::new();
        let mut next = 0;
        let mut failure: Option<Error> = None;
        while next < chunks.len() || !in_flight.is_empty() {
            // Keep up to packet_count commands queued in the probe, but stop sending once
            // one has failed.
            while failure.is_none() && next < chunks.len() && in_flight.len() < self.packet_count {
                let range = chunks[next].clone();
                let packet = Self::encode_transfer(&ops[range.clone()]);
                self.transport.write_packet(&packet)?;
                in_flight.push_back(range);
                next += 1;
            }
            let Some(range) = in_flight.pop_front() else {
                break;
            };
            // Every command sent gets its response read before this returns, whatever
            // fails, or the next command would read a stale one. Only a transport error
            // ends the loop early: then no more responses will come.
            let response = match self.read_response(id::TRANSFER) {
                Ok(n) => self.rx[..n].to_vec(),
                Err(e @ (Error::UnexpectedResponse { .. } | Error::Unsupported(_))) => {
                    failure.get_or_insert(e);
                    continue;
                }
                Err(e) => return Err(e),
            };
            if failure.is_some() {
                // Drain the answers to commands sent before the failure was seen.
                continue;
            }
            match self.decode_transfer(&response, &ops[range.clone()], reads) {
                Ok((count, ack)) if count < range.len() || ack != Ack::Ok => {
                    failure = Some(Error::Ack {
                        ack: if ack == Ack::Ok { Ack::NoResponse } else { ack },
                        completed: range.start + count,
                        requested: ops.len(),
                    });
                }
                Ok(_) => {}
                Err(e) => failure = Some(e),
            }
        }
        match failure {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Sends the `TARGETSEL` write as a raw `DAP_SWD_Sequence`: `DAP_Transfer` cannot carry
    /// it, because the reference firmware treats the missing acknowledge as a protocol
    /// error and leaves SWDIO undriven for the data phase, so the target never sees the
    /// value. Probes without `DAP_SWD_Sequence` (CMSIS-DAP before 1.2) get the
    /// `DAP_Transfer` write, which works only if their firmware special-cases `TARGETSEL`.
    fn write_targetsel(&mut self, targetsel: u32) -> Result<()> {
        if self.swd_sequence != Some(false) {
            match self.command(&targetsel_sequence(targetsel)) {
                Ok(response) => {
                    self.swd_sequence = Some(true);
                    return match response.get(1) {
                        Some(&DAP_OK) => Ok(()),
                        _ => Err(Error::Target(
                            "the probe refused the TARGETSEL sequence".into(),
                        )),
                    };
                }
                Err(Error::Unsupported(_)) => self.swd_sequence = Some(false),
                Err(e) => return Err(e),
            }
        }
        match self.transfer(&[TransferOp::dp_write(0xC, targetsel)], &mut Vec::new()) {
            Ok(()) | Err(Error::Ack { .. }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// `DAP_JTAG_Sequence`: each run is cut into sequences of at most 64 cycles, as many
    /// to a command as fit the probe's packet size both ways.
    fn jtag_sequence(&mut self, runs: &[JtagRun]) -> Result<Vec<Vec<u8>>> {
        if self.capabilities.0 != 0 && !self.capabilities.jtag() {
            return Err(Error::Unsupported("this probe does not implement JTAG"));
        }
        // (run, first cycle, cycles) of each sequence.
        let mut pieces = Vec::new();
        for (r, run) in runs.iter().enumerate() {
            let mut at = 0;
            while at < run.cycles {
                let n = (run.cycles - at).min(MAX_JTAG_SEQUENCE_CYCLES);
                pieces.push((r, at, n));
                at += n;
            }
        }
        let mut tdo: Vec<Vec<u8>> = runs
            .iter()
            .map(|run| {
                vec![
                    0u8;
                    if run.capture {
                        run.cycles.div_ceil(8)
                    } else {
                        0
                    }
                ]
            })
            .collect();
        let packet_size = self.packet_size();
        let mut next = 0;
        while next < pieces.len() {
            let first = next;
            let mut request = vec![id::JTAG_SEQUENCE, 0];
            let mut response_len = 2;
            while next < pieces.len() && next - first < usize::from(u8::MAX) {
                let (r, at, n) = pieces[next];
                let run = &runs[r];
                let bytes = n.div_ceil(8);
                let answer = if run.capture { bytes } else { 0 };
                if request.len() + 1 + bytes > packet_size || response_len + answer > packet_size {
                    break;
                }
                // Bits 5:0 count the cycles, with 0 meaning 64; bit 6 is TMS; bit 7 asks
                // for TDO.
                let info = (n % 64) as u8
                    | if run.tms { JTAG_SEQ_TMS } else { 0 }
                    | if run.capture { JTAG_SEQ_TDO } else { 0 };
                request.push(info);
                request.extend(bit_slice(&run.tdi, at, n));
                response_len += answer;
                next += 1;
            }
            if next == first {
                return Err(Error::InvalidArgument(
                    "the probe's packets are too small for a JTAG sequence",
                ));
            }
            request[1] = (next - first) as u8;
            let response = self.command(&request)?;
            if response.get(1) != Some(&DAP_OK) {
                return Err(Error::Target("the probe failed a JTAG sequence".into()));
            }
            let mut at = 2;
            for &(r, start, n) in &pieces[first..next] {
                if !runs[r].capture {
                    continue;
                }
                let bytes = n.div_ceil(8);
                let data = response
                    .get(at..at + bytes)
                    .ok_or(Error::UnexpectedResponse {
                        what: "a JTAG sequence answer shorter than the TDO it was asked for",
                    })?;
                for i in 0..n {
                    set_bit(&mut tdo[r], start + i, bit(data, i));
                }
                at += bytes;
            }
        }
        Ok(tdo)
    }

    fn set_reset(&mut self, asserted: bool) -> Result<()> {
        let output = if asserted { 0 } else { PIN_NRESET };
        self.command(&[id::SWJ_PINS, output, PIN_NRESET, 0, 0, 0, 0])
            .map(drop)
    }

    fn target_voltage(&mut self) -> Result<u16> {
        Err(Error::Unsupported(
            "standard CMSIS-DAP has no command to measure the target voltage",
        ))
    }
}

/// The `DAP_SWD_Sequence` command that writes `targetsel` to `TARGETSEL`: the 8-bit
/// request, then 5 cycles with SWDIO released (turnaround, the 3 acknowledge bits no
/// target drives, turnaround), then the 32 data bits, their parity bit and 2 idle cycles.
/// The turnaround count assumes the one-cycle turnaround [`Probe::connect`] configures.
pub fn targetsel_sequence(targetsel: u32) -> Vec<u8> {
    let parity = (targetsel.count_ones() & 1) as u8;
    let mut request = vec![id::SWD_SEQUENCE, 3, 8, TARGETSEL_REQUEST, SEQ_INPUT | 5, 35];
    request.extend_from_slice(&targetsel.to_le_bytes());
    request.push(parity);
    request
}

/// Parses `major.minor.patch` (or `major.minor`) from the start of a version string,
/// skipping a leading `v`.
fn parse_version(text: Option<&str>) -> FirmwareVersion {
    let mut parts = text
        .unwrap_or("")
        .trim_start_matches(['v', 'V'])
        .split(|c: char| !c.is_ascii_digit())
        .map(|p| p.parse::<u8>().unwrap_or(0));
    FirmwareVersion {
        major: parts.next().unwrap_or(0),
        minor: parts.next().unwrap_or(0),
        patch: parts.next().unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adi::{ApAddress, DebugPort, MemAp};
    use crate::memory::MemoryAccess;
    use crate::sim::SimTarget;
    use sim::DapSim;
    use std::time::Duration;

    fn probe(packet_size: u16, packet_count: u8) -> CmsisDap<DapSim<SimTarget>> {
        CmsisDap::new(DapSim::new(SimTarget::new(), packet_size, packet_count)).unwrap()
    }

    #[test]
    fn info_is_read_at_open() {
        let mut dap = probe(64, 4);
        assert_eq!(dap.packet_size(), 64);
        assert_eq!(dap.packet_count(), 4);
        assert!(dap.capabilities().swd());
        assert_eq!(dap.protocol_version(), Some("2.1.1"));
        let details = dap.details();
        assert_eq!(details.protocol.as_deref(), Some("CMSIS-DAP 2.1.1"));
        assert_eq!(dap.info().unwrap().firmware.major, 0);
    }

    #[test]
    fn memory_round_trips_through_split_and_pipelined_transfers() {
        let mut dap = probe(64, 4);
        dap.connect(Wire::Swd).unwrap();
        let mut dp = DebugPort::new(dap);
        dp.connect_swd().unwrap();
        dp.power_up(Duration::from_millis(100)).unwrap();
        let data: Vec<u32> = (0..300u32).map(|i| i.wrapping_mul(0x0101_0101)).collect();
        {
            let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
            mem.write_block_u32(0x2000_0000, &data).unwrap();
            let mut back = vec![0; data.len()];
            mem.read_block_u32(0x2000_0000, &mut back).unwrap();
            assert_eq!(back, data);
        }
        let sim = dp.probe().transport();
        // 64-byte packets carry at most 15 reads, so 300 reads need many packets, sent
        // four at a time.
        assert!(sim.max_in_flight() >= 2, "commands were not pipelined");
        assert_eq!(sim.max_in_flight(), 4);
    }

    #[test]
    fn a_bad_response_mid_pipeline_still_drains_the_rest() {
        let mut dap = probe(64, 4);
        dap.connect(Wire::Swd).unwrap();
        let mut dp = DebugPort::new(dap);
        dp.connect_swd().unwrap();
        dp.power_up(Duration::from_millis(100)).unwrap();
        let first = dp.probe().transport().commands();
        // Garble the second packet of a read that needs many.
        dp.probe().transport().garble_response = Some(first + 3);
        let mut back = vec![0; 300];
        let err = MemAp::new(&mut dp, ApAddress::V1(0))
            .read_block_u32(0x2000_0000, &mut back)
            .unwrap_err();
        assert!(matches!(err, Error::UnexpectedResponse { .. }), "{err:?}");
        assert_eq!(
            dp.probe().transport().pending(),
            0,
            "no response may be left for the next command to read"
        );
        // The next command gets its own answer.
        assert_eq!(
            dp.read_dp(crate::adi::DpRegister::DPIDR).unwrap(),
            crate::sim::SIM_DPIDR
        );
    }

    #[test]
    fn faults_report_how_far_the_batch_got() {
        let mut dap = probe(512, 2);
        dap.connect(Wire::Swd).unwrap();
        let ops = [
            TransferOp::dp_write(0x4, 0x5000_0000),
            TransferOp::dp_write(0x8, 0),
            TransferOp::ap_write(0x0, 0x2300_0012),
            TransferOp::ap_write(0x4, 0x2000_0002),
            TransferOp::ap_read(0xC),
            TransferOp::dp_read(0x0),
        ];
        let err = dap.transfer(&ops, &mut Vec::new()).unwrap_err();
        assert!(
            matches!(
                err,
                Error::Ack {
                    ack: Ack::Fault,
                    completed: 4,
                    requested: 6
                }
            ),
            "{err:?}"
        );
    }

    #[test]
    fn long_sequences_are_split_into_256_bit_commands() {
        let mut dap = probe(64, 1);
        dap.connect(Wire::Swd).unwrap();
        let bits = [0xA5u8; 40];
        dap.swj_sequence(300, &bits).unwrap();
        let sim = dap.transport();
        let lens: Vec<u16> = sim.probe().sequences.iter().map(|(n, _)| *n).collect();
        assert_eq!(lens, [256, 44]);
        assert_eq!(sim.probe().sequences[1].1.len(), 6);
    }

    #[test]
    fn reset_drives_the_nreset_pin() {
        let mut dap = probe(64, 1);
        dap.set_reset(true).unwrap();
        dap.set_reset(false).unwrap();
        assert_eq!(dap.transport().probe().resets, 1);
    }

    #[test]
    fn targetsel_sequences_follow_the_swd_write_timing() {
        // 0x0100_2927 has eight bits set, so its parity bit is 0.
        assert_eq!(
            targetsel_sequence(0x0100_2927),
            [0x1D, 3, 8, 0x99, 0x85, 35, 0x27, 0x29, 0x00, 0x01, 0x00]
        );
        assert_eq!(targetsel_sequence(0x0000_0001)[10], 0x01);
    }

    #[test]
    fn dap_transfer_cannot_select_a_multidrop_port() {
        use crate::sim::{Rp2040Sim, SimChip};
        let sim = SimTarget::with_chip(SimChip::Rp2040(Rp2040Sim::new()));
        let mut dap = CmsisDap::new(DapSim::new(sim, 64, 4)).unwrap();
        dap.connect(Wire::Swd).unwrap();
        dap.swj_sequence(51, &[0xFF; 7]).unwrap();
        let err = dap
            .transfer(
                &[TransferOp::dp_write(
                    0xC,
                    crate::chips::rp2040::TARGETSEL_CORE0,
                )],
                &mut Vec::new(),
            )
            .unwrap_err();
        assert!(
            matches!(
                err,
                Error::Ack {
                    ack: Ack::NoResponse,
                    ..
                }
            ),
            "{err:?}"
        );
        // The value never reached the target, so nothing answers the DPIDR read.
        assert!(
            dap.transfer(&[TransferOp::dp_read(0x0)], &mut Vec::new())
                .is_err()
        );
    }

    #[test]
    fn rp2040_is_selected_over_cmsis_dap_with_an_swd_sequence() {
        use crate::sim::{Rp2040Sim, SimChip};
        use crate::target::{AttachOptions, Target};
        let sim = SimTarget::with_chip(SimChip::Rp2040(Rp2040Sim::new()));
        let dap = CmsisDap::new(DapSim::new(sim, 64, 4)).unwrap();
        let mut target = Target::attach(dap, &AttachOptions::default()).unwrap();
        assert_eq!(target.description().name, "RP2040");
        assert_eq!(
            target.multidrop_target(),
            Some(crate::chips::rp2040::TARGETSEL_CORE0)
        );
        assert_eq!(target.probe().swd_sequence, Some(true));
    }

    #[test]
    fn versions_parse_leniently() {
        assert_eq!(
            parse_version(Some("v2.1.3")),
            FirmwareVersion {
                major: 2,
                minor: 1,
                patch: 3
            }
        );
        assert_eq!(parse_version(Some("1.10")).minor, 10);
        assert_eq!(parse_version(None), FirmwareVersion::default());
    }
}
