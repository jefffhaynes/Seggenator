//! A CMSIS-DAP probe in software, for tests.
//!
//! [`DapSim`] is a [`DapTransport`] that answers CMSIS-DAP command packets itself, carrying
//! them out on an inner [`Probe`] (normally a [`SimTarget`](crate::sim::SimTarget)). It
//! buffers responses like a real probe, so pipelined commands can be tested, and records
//! the most commands it ever had queued.

use std::collections::VecDeque;

use dseg_proto::{Ack, Port, TransferOp, Wire};

use super::{DapTransport, id, info};
use crate::jtag::JtagRun;
use crate::{Error, Probe, Result};

/// A software CMSIS-DAP probe. See the [module docs](self).
#[derive(Debug)]
pub struct DapSim<P> {
    probe: P,
    packet_size: u16,
    packet_count: u8,
    responses: VecDeque<Vec<u8>>,
    max_in_flight: usize,
    commands: usize,
    /// The command, counted from 1 as [`commands`](Self::commands) counts them, whose
    /// response comes back with a wrong command byte, as a probe with a firmware bug
    /// might send.
    pub garble_response: Option<usize>,
}

impl<P: Probe> DapSim<P> {
    /// A probe with the given packet size and count, in front of `probe`.
    pub fn new(probe: P, packet_size: u16, packet_count: u8) -> Self {
        Self {
            probe,
            packet_size,
            packet_count,
            responses: VecDeque::new(),
            max_in_flight: 0,
            commands: 0,
            garble_response: None,
        }
    }

    /// The probe behind it.
    pub fn probe(&mut self) -> &mut P {
        &mut self.probe
    }

    /// The most commands that were ever waiting for their response to be read.
    pub fn max_in_flight(&self) -> usize {
        self.max_in_flight
    }

    /// Commands handled so far.
    pub fn commands(&self) -> usize {
        self.commands
    }

    /// Responses waiting to be read.
    pub fn pending(&self) -> usize {
        self.responses.len()
    }

    fn info(&self, which: u8) -> Vec<u8> {
        let payload: Vec<u8> = match which {
            info::PACKET_SIZE => self.packet_size.to_le_bytes().to_vec(),
            info::PACKET_COUNT => vec![self.packet_count],
            // SWD and JTAG.
            info::CAPABILITIES => vec![0x03],
            info::PROTOCOL_VERSION => b"2.1.1".to_vec(),
            info::FIRMWARE_VERSION => b"0.1.0".to_vec(),
            info::PRODUCT => b"Simulated CMSIS-DAP".to_vec(),
            info::SERIAL_NUMBER => b"SIM0001".to_vec(),
            _ => Vec::new(),
        };
        let mut response = vec![id::INFO, payload.len() as u8];
        response.extend(payload);
        response
    }

    fn status(command: u8, result: Result<()>) -> Vec<u8> {
        vec![command, if result.is_ok() { 0x00 } else { 0xFF }]
    }

    /// `DAP_SWD_Sequence`. The cycles are collected as driven bits or released cycles; a
    /// sequence that has the shape of a `TARGETSEL` write (request, five released cycles,
    /// 32 data bits and a correct parity bit) is delivered to the inner probe. Released
    /// cycles read as ones, like a pulled-up SWDIO line nobody drives.
    fn swd_sequence(&mut self, packet: &[u8]) -> Vec<u8> {
        let count = usize::from(*packet.get(1).unwrap_or(&0));
        let mut at = 2;
        let mut cycles: Vec<Option<bool>> = Vec::new();
        let mut response = vec![id::SWD_SEQUENCE, 0x00];
        for _ in 0..count {
            let Some(&info) = packet.get(at) else {
                return vec![id::SWD_SEQUENCE, 0xFF];
            };
            at += 1;
            let clocks = match usize::from(info & 0x3F) {
                0 => 64,
                n => n,
            };
            let bytes = clocks.div_ceil(8);
            if info & 0x80 != 0 {
                cycles.extend(std::iter::repeat_n(None, clocks));
                response.extend(std::iter::repeat_n(0xFF, bytes));
            } else {
                let Some(data) = packet.get(at..at + bytes) else {
                    return vec![id::SWD_SEQUENCE, 0xFF];
                };
                at += bytes;
                cycles.extend((0..clocks).map(|i| Some(data[i / 8] >> (i % 8) & 1 != 0)));
            }
        }
        if let Some(targetsel) = targetsel_in(&cycles) {
            let _ = self.probe.write_targetsel(targetsel);
        }
        response
    }

    /// `DAP_JTAG_Sequence`, carried out on the inner probe's
    /// [`jtag_sequence`](Probe::jtag_sequence).
    fn jtag_sequence(&mut self, packet: &[u8]) -> Vec<u8> {
        let failed = vec![id::JTAG_SEQUENCE, 0xFF];
        let count = usize::from(*packet.get(1).unwrap_or(&0));
        let mut at = 2;
        let mut runs = Vec::with_capacity(count);
        for _ in 0..count {
            let Some(&info) = packet.get(at) else {
                return failed;
            };
            at += 1;
            let cycles = match usize::from(info & 0x3F) {
                0 => 64,
                n => n,
            };
            let bytes = cycles.div_ceil(8);
            let Some(tdi) = packet.get(at..at + bytes) else {
                return failed;
            };
            at += bytes;
            runs.push(JtagRun::shift(
                cycles,
                info & 0x40 != 0,
                tdi.to_vec(),
                info & 0x80 != 0,
            ));
        }
        match self.probe.jtag_sequence(&runs) {
            Ok(tdo) => {
                let mut response = vec![id::JTAG_SEQUENCE, 0x00];
                for (run, data) in runs.iter().zip(tdo) {
                    if run.capture {
                        response.extend(data);
                    }
                }
                response
            }
            Err(_) => failed,
        }
    }

    fn transfer(&mut self, packet: &[u8]) -> Vec<u8> {
        let count = usize::from(*packet.get(2).unwrap_or(&0));
        let mut ops = Vec::with_capacity(count);
        let mut at = 3;
        for _ in 0..count {
            let Some(&request) = packet.get(at) else {
                return vec![id::TRANSFER, 0, 0];
            };
            at += 1;
            let address = request & 0x0C;
            let ap = request & 0x01 != 0;
            let op = if request & 0x02 != 0 {
                if ap {
                    TransferOp::ap_read(address)
                } else {
                    TransferOp::dp_read(address)
                }
            } else {
                let Some(bytes) = packet.get(at..at + 4) else {
                    return vec![id::TRANSFER, 0, 0];
                };
                at += 4;
                let value = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                if ap {
                    TransferOp::ap_write(address, value)
                } else {
                    TransferOp::dp_write(address, value)
                }
            };
            ops.push(op);
        }
        // No target acknowledges a TARGETSEL write (DP write to 0xC). The reference firmware
        // takes the missing acknowledge as a protocol error and clocks the data phase with
        // SWDIO undriven, so the value never reaches the target: the batch stops there.
        let targetsel = ops
            .iter()
            .position(|op| op.port == Port::Dp && op.address == 0xC && !op.is_read());
        let run = &ops[..targetsel.unwrap_or(ops.len())];
        let mut reads = Vec::new();
        let (completed, ack) = match self.probe.transfer(run, &mut reads) {
            Ok(()) if run.len() < ops.len() => (run.len(), Ack::NoResponse),
            Ok(()) => (ops.len(), Ack::Ok),
            Err(Error::Ack { ack, completed, .. }) => (completed, ack),
            Err(_) => (0, Ack::NoResponse),
        };
        let ack_bits = match ack {
            Ack::Ok => 1,
            Ack::Wait => 2,
            Ack::Fault => 4,
            Ack::NoResponse => 7,
            Ack::ParityError => 1 | (1 << 3),
        };
        let mut response = vec![id::TRANSFER, completed as u8, ack_bits];
        for value in reads {
            response.extend_from_slice(&value.to_le_bytes());
        }
        response
    }

    fn serve(&mut self, packet: &[u8]) -> Vec<u8> {
        let Some(&command) = packet.first() else {
            return vec![0xFF];
        };
        match command {
            id::INFO => self.info(*packet.get(1).unwrap_or(&0)),
            id::HOST_STATUS | id::TRANSFER_CONFIGURE | id::SWD_CONFIGURE => vec![command, 0],
            id::CONNECT => {
                let port = *packet.get(1).unwrap_or(&0);
                let wire = if port == 2 { Wire::Jtag } else { Wire::Swd };
                match self.probe.connect(wire) {
                    Ok(()) => vec![command, if port == 0 { 1 } else { port }],
                    Err(_) => vec![command, 0],
                }
            }
            id::DISCONNECT => Self::status(command, self.probe.disconnect()),
            id::TRANSFER => self.transfer(packet),
            id::SWD_SEQUENCE => self.swd_sequence(packet),
            id::JTAG_SEQUENCE => self.jtag_sequence(packet),
            id::SWJ_CLOCK => {
                let hz = packet
                    .get(1..5)
                    .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                Self::status(command, self.probe.set_clock(hz).map(drop))
            }
            id::SWJ_SEQUENCE => {
                let count = match packet.get(1) {
                    Some(0) => 256,
                    Some(&n) => u16::from(n),
                    None => return vec![command, 0xFF],
                };
                let bytes = packet.get(2..).unwrap_or(&[]);
                Self::status(command, self.probe.swj_sequence(count, bytes))
            }
            id::SWJ_PINS => {
                let output = *packet.get(1).unwrap_or(&0);
                let select = *packet.get(2).unwrap_or(&0);
                if select & 0x80 != 0 {
                    let _ = self.probe.set_reset(output & 0x80 == 0);
                }
                vec![command, output]
            }
            _ => vec![0xFF],
        }
    }
}

/// The value of a `TARGETSEL` write in a run of SWD cycles (`None` for a cycle with SWDIO
/// released): the request `0x99`, five released cycles, then 32 data bits and their even
/// parity, all driven. `None` if the cycles are anything else or the parity is wrong, in
/// which case a real target ignores the write too.
fn targetsel_in(cycles: &[Option<bool>]) -> Option<u32> {
    let driven = |range: std::ops::Range<usize>| -> Option<Vec<bool>> {
        cycles.get(range)?.iter().copied().collect()
    };
    let request = driven(0..8)?;
    let request = request
        .iter()
        .enumerate()
        .fold(0u8, |acc, (i, &b)| acc | (u8::from(b) << i));
    if request != 0x99 || cycles.get(8..13)?.iter().any(Option::is_some) {
        return None;
    }
    let data = driven(13..46)?;
    let value = data[..32]
        .iter()
        .enumerate()
        .fold(0u32, |acc, (i, &b)| acc | (u32::from(b) << i));
    (value.count_ones() % 2 == u32::from(data[32])).then_some(value)
}

impl<P: Probe> DapTransport for DapSim<P> {
    fn write_packet(&mut self, packet: &[u8]) -> Result<()> {
        if packet.len() > usize::from(self.packet_size) {
            return Err(Error::Transport(format!(
                "command of {} bytes exceeds the packet size {}",
                packet.len(),
                self.packet_size
            )));
        }
        if self.responses.len() >= usize::from(self.packet_count) {
            return Err(Error::Transport(
                "more commands queued than the probe's packet count".into(),
            ));
        }
        // An inner probe with no working transport is one that was unplugged: the packet has
        // nowhere to go.
        if let Err(e @ Error::Transport(_)) = self.probe.info() {
            return Err(e);
        }
        self.commands += 1;
        let mut response = self.serve(packet);
        if self.garble_response == Some(self.commands) {
            response[0] = 0x7F;
        }
        self.responses.push_back(response);
        self.max_in_flight = self.max_in_flight.max(self.responses.len());
        Ok(())
    }

    fn read_packet(&mut self, buf: &mut [u8]) -> Result<usize> {
        let response = self
            .responses
            .pop_front()
            .ok_or_else(|| Error::Transport("read with no command outstanding".into()))?;
        if response.len() > usize::from(self.packet_size) {
            return Err(Error::Transport("response exceeds the packet size".into()));
        }
        buf[..response.len()].copy_from_slice(&response);
        Ok(response.len())
    }
}
