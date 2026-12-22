//! An emulated ST-LINK in front of any [`Probe`], usually a
//! [`SimTarget`](crate::sim::SimTarget), so that [`StLink`](super::StLink) can be tested
//! end to end without hardware.
//!
//! [`StLinkSim`] answers the commands [`StLink`](super::StLink) sends the way an STLINK-V3
//! (or, with [`StLinkSim::with_version`], an older ST-LINK) does: it enters and leaves SWD
//! mode, writes `SELECT` itself for each register command, opens access ports with
//! `INIT_AP` and refuses access ports that are not open, runs memory commands of up to
//! [`MEMORY_BUFFER`] bytes as `CSW`, `TAR` and `DRW` transfers, writing `TAR` again at
//! each 1 KiB boundary so that a command may cross one, and keeps the status of the last
//! memory command for `GETLASTRWSTATUS2`. Every command block it receives is kept, in order, for tests that
//! count round trips.

use std::collections::BTreeSet;

use dseg_proto::{Ack, TransferOp, Wire};

use super::{StLinkTransport, cmd, mode, status};
use crate::{Error, Probe, Result};

/// Most bytes one 32-bit memory command moves: the probe's buffer.
pub const MEMORY_BUFFER: usize = 6144;

/// SWD clocks an STLINK-V3 offers, in kHz.
const V3_CLOCKS: &[u32] = &[24_000, 8_000, 3_300, 1_000, 200, 50, 5];

/// Line reset, JTAG-to-SWD switch, line reset and idle cycles: what the probe sends on
/// entering SWD mode.
const ENTER_SEQUENCES: &[(u16, &[u8])] = &[
    (51, &[0xFF; 7]),
    (16, &[0x9E, 0xE7]),
    (51, &[0xFF; 7]),
    (8, &[0x00]),
];

/// An emulated ST-LINK. See the [module docs](self).
#[derive(Debug)]
pub struct StLinkSim<P> {
    probe: P,
    stlink: u8,
    jtag: u8,
    mode: u8,
    clock_khz: u32,
    open: BTreeSet<u8>,
    /// `DPBANKSEL` the probe last wrote.
    dp_bank: u32,
    last_memory_status: u8,
    commands: Vec<[u8; 16]>,
}

impl<P: Probe> StLinkSim<P> {
    /// An STLINK-V3E with firmware V3J15M7B5S1 in front of `probe`, in mass-storage mode.
    pub fn new(probe: P) -> Self {
        Self::with_version(probe, 3, 15)
    }

    /// An ST-LINK of generation `stlink` (2 or 3) with JTAG firmware version `jtag`.
    pub fn with_version(probe: P, stlink: u8, jtag: u8) -> Self {
        Self {
            probe,
            stlink,
            jtag,
            mode: mode::MASS,
            clock_khz: if stlink >= 3 { 24_000 } else { 4000 },
            open: BTreeSet::new(),
            dp_bank: 0,
            last_memory_status: status::OK,
            commands: Vec::new(),
        }
    }

    /// The probe behind the emulated ST-LINK.
    pub fn probe(&mut self) -> &mut P {
        &mut self.probe
    }

    /// Every command block received, in order.
    pub fn commands(&self) -> &[[u8; 16]] {
        &self.commands
    }

    /// Puts the probe in a mode, as a tool that quit without closing it would leave it.
    pub fn set_mode(&mut self, mode: u8) {
        self.mode = mode;
    }

    /// The SWD clock last set, in kHz.
    pub fn clock_khz(&self) -> u32 {
        self.clock_khz
    }

    fn version_answer(&self, answer: &mut [u8]) {
        let word: u16 = if self.stlink >= 3 {
            u16::from(self.stlink) << 12
        } else {
            (u16::from(self.stlink) << 12) | (u16::from(self.jtag) << 6) | 7
        };
        let pid: u16 = if self.stlink >= 3 {
            super::pid::V3E
        } else {
            super::pid::V2
        };
        let mut bytes = [0u8; 6];
        bytes[..2].copy_from_slice(&word.to_be_bytes());
        bytes[2..4].copy_from_slice(&super::VENDOR_ID.to_le_bytes());
        bytes[4..6].copy_from_slice(&pid.to_le_bytes());
        fill(answer, &bytes);
    }

    /// Selects `register` of access port `ap`, or of the debug port when `ap` is `None`,
    /// and runs one transfer.
    fn register(&mut self, ap: Option<u8>, register: u16, value: Option<u32>) -> (u8, u32) {
        let mut ops = Vec::with_capacity(2);
        let op = match ap {
            Some(apsel) => {
                ops.push(TransferOp::dp_write(
                    0x8,
                    (u32::from(apsel) << 24) | u32::from(register & 0xF0) | self.dp_bank,
                ));
                match value {
                    Some(v) => TransferOp::ap_write((register & 0xC) as u8, v),
                    None => TransferOp::ap_read((register & 0xC) as u8),
                }
            }
            None => {
                let bank = u32::from(register >> 4) & 0xF;
                if bank != self.dp_bank {
                    ops.push(TransferOp::dp_write(0x8, bank));
                    self.dp_bank = bank;
                }
                match value {
                    Some(v) => TransferOp::dp_write((register & 0xC) as u8, v),
                    None => TransferOp::dp_read((register & 0xC) as u8),
                }
            }
        };
        ops.push(op);
        let mut reads = Vec::new();
        match self.probe.transfer(&ops, &mut reads) {
            Ok(()) => (status::OK, reads.first().copied().unwrap_or(0)),
            Err(Error::Ack { ack, .. }) => (ack_status(ack, ap.is_some()), 0),
            Err(_) => (status::SWD_DP_ERROR, 0),
        }
    }

    fn memory(&mut self, block: &[u8; 16], data_out: &[u8], data_in: &mut [u8]) {
        let address = u32::from_le_bytes([block[2], block[3], block[4], block[5]]);
        let len = usize::from(u16::from_le_bytes([block[6], block[7]]));
        let apsel = block[8];
        let csw_high = u32::from_le_bytes([block[9], block[10], block[11], 0]);
        if !self.open.contains(&apsel) {
            self.last_memory_status = status::BAD_AP_ERROR;
            return;
        }
        if len > MEMORY_BUFFER {
            // More than the probe's buffer holds.
            self.last_memory_status = status::SWD_AP_ERROR;
            return;
        }
        let reading = block[1] == cmd::READMEM_32BIT;
        let mut ops = vec![
            TransferOp::dp_write(0x8, u32::from(apsel) << 24 | self.dp_bank),
            // 32-bit accesses, single auto-increment.
            TransferOp::ap_write(0x0, (csw_high << 8) | 0x12),
        ];
        for i in 0..len / 4 {
            let at = address.wrapping_add(4 * i as u32);
            // TAR first, and again at each 1 KiB boundary, where a MEM-AP's auto-increment
            // may stop carrying: commands may cross boundaries in SWD mode.
            if i == 0 || at.is_multiple_of(0x400) {
                ops.push(TransferOp::ap_write(0x4, at));
            }
            ops.push(if reading {
                TransferOp::ap_read(0xC)
            } else {
                let offset = 4 * i;
                TransferOp::ap_write(
                    0xC,
                    u32::from_le_bytes([
                        data_out[offset],
                        data_out[offset + 1],
                        data_out[offset + 2],
                        data_out[offset + 3],
                    ]),
                )
            });
        }
        let mut reads = Vec::new();
        self.last_memory_status = match self.probe.transfer(&ops, &mut reads) {
            Ok(()) => status::OK,
            Err(Error::Ack { ack, .. }) => ack_status(ack, true),
            Err(_) => status::SWD_AP_ERROR,
        };
        for (i, word) in reads.iter().enumerate() {
            if let Some(slot) = data_in.get_mut(4 * i..4 * i + 4) {
                slot.copy_from_slice(&word.to_le_bytes());
            }
        }
    }

    fn debug(&mut self, block: &[u8; 16], data_out: &[u8], data_in: &mut [u8]) -> Result<()> {
        let port = u16::from_le_bytes([block[2], block[3]]);
        let register = u16::from_le_bytes([block[4], block[5]]);
        let ap = (port != cmd::DEBUG_PORT).then_some(port as u8);
        match block[1] {
            cmd::ENTER => {
                self.probe.connect(Wire::Swd)?;
                for (bits, sequence) in ENTER_SEQUENCES {
                    self.probe.swj_sequence(*bits, sequence)?;
                }
                self.dp_bank = 0;
                self.open.clear();
                let mut reads = Vec::new();
                let found = self
                    .probe
                    .transfer(&[TransferOp::dp_read(0x0)], &mut reads)
                    .is_ok();
                if found {
                    self.mode = mode::DEBUG;
                    fill(data_in, &[status::OK, 0]);
                } else {
                    fill(data_in, &[status::JTAG_GET_IDCODE_ERROR, 0]);
                }
            }
            cmd::EXIT => {
                self.probe.disconnect()?;
                self.open.clear();
                self.mode = mode::MASS;
            }
            cmd::READ_DAP_REG => {
                let code = match ap {
                    Some(apsel) if register != 0xFC && !self.open.contains(&apsel) => {
                        status::BAD_AP_ERROR
                    }
                    _ => status::OK,
                };
                let (code, value) = if code == status::OK {
                    self.register(ap, register, None)
                } else {
                    (code, 0)
                };
                let v = value.to_le_bytes();
                fill(data_in, &[code, 0, 0, 0, v[0], v[1], v[2], v[3]]);
            }
            cmd::WRITE_DAP_REG => {
                let value = u32::from_le_bytes([block[6], block[7], block[8], block[9]]);
                let code = match ap {
                    Some(apsel) if !self.open.contains(&apsel) => status::BAD_AP_ERROR,
                    // The probe refuses overrun detection.
                    None if register == 0x4 && value & 1 != 0 => status::SWD_DP_ERROR,
                    _ => self.register(ap, register, Some(value)).0,
                };
                fill(data_in, &[code, 0]);
            }
            cmd::INIT_AP => {
                self.open.insert(block[2]);
                fill(data_in, &[status::OK, 0]);
            }
            cmd::CLOSE_AP_DBG => {
                self.open.remove(&block[2]);
                fill(data_in, &[status::OK, 0]);
            }
            cmd::READMEM_32BIT | cmd::WRITEMEM_32BIT => self.memory(block, data_out, data_in),
            cmd::GETLASTRWSTATUS2 => {
                fill(
                    data_in,
                    &[std::mem::replace(&mut self.last_memory_status, status::OK)],
                );
            }
            cmd::DRIVE_NRST => {
                self.probe.set_reset(block[2] == 0)?;
                fill(data_in, &[status::OK, 0]);
            }
            cmd::GET_COM_FREQ if self.stlink >= 3 => {
                let mut answer = vec![0u8; 52];
                answer[0] = status::OK;
                answer[8] = V3_CLOCKS.len() as u8;
                for (i, khz) in V3_CLOCKS.iter().enumerate() {
                    answer[12 + 4 * i..16 + 4 * i].copy_from_slice(&khz.to_le_bytes());
                }
                fill(data_in, &answer);
            }
            cmd::SET_COM_FREQ if self.stlink >= 3 => {
                let khz = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
                self.clock_khz = khz;
                fill(data_in, &[status::OK]);
            }
            cmd::SWD_SET_FREQ => {
                let divisor = u16::from_le_bytes([block[2], block[3]]);
                self.clock_khz = super::V2_SWD_CLOCKS
                    .iter()
                    .find(|&&(_, d)| d == divisor)
                    .map_or(4000, |&(f, _)| f);
                fill(data_in, &[status::OK, 0]);
            }
            _ => fill(data_in, &[status::UNKNOWN_COMMAND, 0]),
        }
        Ok(())
    }
}

/// The status byte an ST-LINK answers for an acknowledge.
fn ack_status(ack: Ack, access_port: bool) -> u8 {
    match (ack, access_port) {
        (Ack::Wait, true) => status::SWD_AP_WAIT,
        (Ack::Wait, false) => status::SWD_DP_WAIT,
        (Ack::Fault, true) => status::SWD_AP_FAULT,
        (Ack::Fault, false) => status::SWD_DP_FAULT,
        (Ack::ParityError, true) => status::SWD_AP_PARITY_ERROR,
        (Ack::ParityError, false) => status::SWD_DP_PARITY_ERROR,
        (_, true) => status::SWD_AP_ERROR,
        (_, false) => status::SWD_DP_ERROR,
    }
}

/// Copies as much of `bytes` as fits into the start of `answer`.
fn fill(answer: &mut [u8], bytes: &[u8]) {
    let n = answer.len().min(bytes.len());
    answer[..n].copy_from_slice(&bytes[..n]);
}

impl<P: Probe> StLinkTransport for StLinkSim<P> {
    fn command(&mut self, block: &[u8; 16], data_out: &[u8], data_in: &mut [u8]) -> Result<()> {
        self.commands.push(*block);
        data_in.fill(0);
        match block[0] {
            cmd::GET_VERSION => self.version_answer(data_in),
            cmd::GET_VERSION_EX => fill(
                data_in,
                &[
                    self.stlink,
                    1,
                    self.jtag,
                    7,
                    5,
                    0,
                    0,
                    0,
                    0x83,
                    0x04,
                    0x4E,
                    0x37,
                ],
            ),
            cmd::GET_CURRENT_MODE => fill(data_in, &[self.mode, 0]),
            cmd::GET_TARGET_VOLTAGE => {
                // Half of 3.3 V against the 1.2 V reference: 1375 / 1000.
                let mut answer = [0u8; 8];
                answer[..4].copy_from_slice(&1000u32.to_le_bytes());
                answer[4..].copy_from_slice(&1375u32.to_le_bytes());
                fill(data_in, &answer);
            }
            cmd::DFU if block[1] == cmd::DFU_EXIT => self.mode = mode::MASS,
            cmd::SWIM if block[1] == cmd::SWIM_EXIT => self.mode = mode::MASS,
            cmd::DEBUG => self.debug(block, data_out, data_in)?,
            _ => fill(data_in, &[status::UNKNOWN_COMMAND, 0]),
        }
        Ok(())
    }
}
