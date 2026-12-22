//! CMSIS-DAP v2 command processor.
//!
//! Implements the commands of CMSIS-DAP 2.1 that a debugger needs for SWD and JTAG targets,
//! plus SWO over the trace endpoint or `DAP_SWO_Data`, and a few vendor commands
//! (`0x80`-`0x82`) for what the standard doesn't cover. Requests and responses are one USB
//! packet each.

use embassy_time::{Duration, block_for};

use crate::board::{self, NRST_DRIVE, NTRST, SWCLK, SWDIO_IN, TDI, TDO};
use crate::probe::{Mode, Op, Probe};
use crate::swo::Swo;
use crate::{power, swo};

/// Largest request and response: one high-speed bulk packet.
pub const PACKET_SIZE: usize = 512;
/// Packets the host may queue before waiting for a response.
pub const PACKET_COUNT: u8 = 4;

const OK: u8 = 0x00;
const ERROR: u8 = 0xFF;

/// Answer space a command inside `DAP_ExecuteCommands` needs before it is run. The longest
/// fixed-size answer is `DAP_Info` for the serial number: 24 characters plus the command
/// byte, the length byte and the terminating zero.
const MIN_NESTED_SPACE: usize = 32;

mod id {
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
    pub const JTAG_CONFIGURE: u8 = 0x15;
    pub const JTAG_IDCODE: u8 = 0x16;
    pub const SWO_TRANSPORT: u8 = 0x17;
    pub const SWO_MODE: u8 = 0x18;
    pub const SWO_BAUDRATE: u8 = 0x19;
    pub const SWO_CONTROL: u8 = 0x1A;
    pub const SWO_STATUS: u8 = 0x1B;
    pub const SWO_DATA: u8 = 0x1C;
    pub const SWD_SEQUENCE: u8 = 0x1D;
    pub const SWO_EXTENDED_STATUS: u8 = 0x1E;
    pub const EXECUTE_COMMANDS: u8 = 0x7F;
    pub const QUEUE_COMMANDS: u8 = 0x7E;
    /// Vendor: target power. Request: 1 byte, nonzero for on. Response: status, VTREF mV.
    pub const VENDOR_TARGET_POWER: u8 = 0x80;
    /// Vendor: voltages. Response: VTREF mV, nRESET mV.
    pub const VENDOR_VOLTAGES: u8 = 0x81;
    /// Vendor: restart into the USB bootloader. Response: status, then the probe resets.
    pub const VENDOR_BOOTLOADER: u8 = 0x82;
    /// Vendor: SWD read sampling point. Request: 1 byte, 0 for SPI1's normal point, 1 for
    /// half a clock later. Response: status. The host picks the one that reads `DPIDR`
    /// reliably at the chosen clock (see `swd`).
    pub const VENDOR_SWD_SAMPLE_LATE: u8 = 0x83;
}

/// How SWO data reaches the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwoTransport {
    /// Not configured.
    None,
    /// Read with `DAP_SWO_Data`.
    Command,
    /// Streamed on the trace endpoint.
    Endpoint,
}

/// What the caller must do after sending a response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    /// Nothing.
    Nothing,
    /// Restart into the bootloader.
    EnterBootloader,
}

/// The CMSIS-DAP side of the debug task.
pub struct Dap {
    /// SWO transport chosen by the host.
    pub swo_transport: SwoTransport,
    after: After,
}

impl Default for Dap {
    fn default() -> Self {
        Self::new()
    }
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Bit count of one `DAP_SWD_Sequence` or `DAP_JTAG_Sequence` entry: the low six bits of
/// its info byte, where 0 means 64.
fn sequence_bits(info: u8) -> usize {
    match info & 0x3F {
        0 => 64,
        n => usize::from(n),
    }
}

/// Walks a `DAP_SWD_Sequence` (`jtag` false) or `DAP_JTAG_Sequence` (`jtag` true) request
/// and returns where it ends and how long its answer will be, or `None` if the request is
/// truncated. Checking this before clocking anything means a bad request is refused whole
/// instead of being half sent to the target.
///
/// Bit 7 of an entry's info byte asks for data to be captured. In SWD a capturing entry
/// carries no data in the request; in JTAG every entry carries its TDI bits.
fn sequence_extent(req: &[u8], jtag: bool) -> Option<(usize, usize)> {
    let count = *req.get(1)?;
    let mut rin = 2;
    let mut rout = 2;
    for _ in 0..count {
        let info = *req.get(rin)?;
        rin += 1;
        let bytes = sequence_bits(info).div_ceil(8);
        let capture = info & 0x80 != 0;
        if jtag || !capture {
            rin += bytes;
        }
        if capture {
            rout += bytes;
        }
    }
    (rin <= req.len()).then_some((rin, rout))
}

/// Writes a string `DAP_Info` answer: length byte then text with a terminating zero.
fn info_str(resp: &mut [u8], s: &str) -> usize {
    let b = s.as_bytes();
    resp[1] = (b.len() + 1) as u8;
    resp[2..2 + b.len()].copy_from_slice(b);
    resp[2 + b.len()] = 0;
    3 + b.len()
}

impl Dap {
    /// Fresh state.
    pub const fn new() -> Self {
        Self {
            swo_transport: SwoTransport::None,
            after: After::Nothing,
        }
    }

    /// Processes one request packet into `resp`; returns the response length (0 for no
    /// response) and what to do once it has been sent.
    pub fn handle(
        &mut self,
        probe: &mut Probe,
        swo: &mut Swo,
        req: &[u8],
        resp: &mut [u8],
    ) -> (usize, After) {
        self.after = After::Nothing;
        let (_, len) = self.command(probe, swo, req, resp);
        (len, self.after)
    }

    /// Runs one command; returns (request bytes consumed, response bytes produced).
    fn command(
        &mut self,
        probe: &mut Probe,
        swo: &mut Swo,
        req: &[u8],
        resp: &mut [u8],
    ) -> (usize, usize) {
        let Some(&cmd) = req.first() else {
            return (0, 0);
        };
        resp[0] = cmd;
        // Every command checks its own length; a short request answers with an error.
        let short = |need: usize| req.len() < need;
        match cmd {
            id::INFO if !short(2) => (2, self.info(req[1], resp)),
            id::HOST_STATUS if !short(3) => {
                if req[1] == 0 {
                    board::LED.set(req[2] != 0);
                }
                resp[1] = OK;
                (3, 2)
            }
            id::CONNECT if !short(2) => {
                let mode = match req[1] {
                    0 | 1 => Mode::Swd,
                    2 => Mode::Jtag,
                    _ => Mode::Off,
                };
                probe.connect(mode);
                resp[1] = match mode {
                    Mode::Swd => 1,
                    Mode::Jtag => 2,
                    Mode::Off => 0,
                };
                (2, 2)
            }
            id::DISCONNECT => {
                probe.disconnect();
                resp[1] = OK;
                (1, 2)
            }
            id::TRANSFER_CONFIGURE if !short(6) => {
                probe.swd.config.idle_cycles = req[1];
                probe.jtag.idle_cycles = req[1];
                probe.config.wait_retry = u16_at(req, 2);
                probe.config.match_retry = u16_at(req, 4);
                resp[1] = OK;
                (6, 2)
            }
            id::TRANSFER if !short(3) => self.transfer(probe, req, resp),
            id::TRANSFER_BLOCK if !short(5) => self.transfer_block(probe, req, resp),
            // Transfers run to completion before the next packet is read, so there is never
            // one to abort. No response, as the specification says.
            id::TRANSFER_ABORT => (1, 0),
            id::WRITE_ABORT if !short(6) => {
                if !probe.select_device(req[1]) {
                    resp[1] = ERROR;
                    return (6, 2);
                }
                let op = Op {
                    request: 0x00,
                    data: u32_at(req, 2),
                };
                let result = probe.run_batch(core::iter::once(op), |_| {});
                resp[1] = if result.completed == 1 { OK } else { ERROR };
                (6, 2)
            }
            id::DELAY if !short(3) => {
                block_for(Duration::from_micros(u64::from(u16_at(req, 1))));
                resp[1] = OK;
                (3, 2)
            }
            id::RESET_TARGET => {
                NRST_DRIVE.set_high();
                block_for(Duration::from_millis(20));
                NRST_DRIVE.set_low();
                block_for(Duration::from_millis(10));
                resp[1] = OK;
                // No device-specific reset sequence.
                resp[2] = 0;
                (1, 3)
            }
            id::SWJ_PINS if !short(7) => {
                swj_pins(probe, req[1], req[2]);
                let wait = u32_at(req, 3);
                if wait > 0 {
                    block_for(Duration::from_micros(u64::from(wait.min(3_000_000))));
                }
                resp[1] = read_pins();
                (7, 2)
            }
            id::SWJ_CLOCK if !short(5) => {
                probe.set_clock(u32_at(req, 1));
                resp[1] = OK;
                (5, 2)
            }
            id::SWJ_SEQUENCE if !short(2) => {
                let bits = match req[1] {
                    0 => 256,
                    n => usize::from(n),
                };
                let bytes = bits.div_ceil(8);
                if short(2 + bytes) {
                    resp[1] = ERROR;
                    return (req.len(), 2);
                }
                let data = &req[2..2 + bytes];
                resp[1] = OK;
                match probe.mode() {
                    // The pins are released and SPI1 is off, so there is nothing to clock.
                    Mode::Off => resp[1] = ERROR,
                    Mode::Swd => probe.swd.sequence(data, bits),
                    Mode::Jtag => {
                        for (i, chunk) in data.chunks(4).enumerate() {
                            let mut word = 0u32;
                            for (j, b) in chunk.iter().enumerate() {
                                word |= u32::from(*b) << (8 * j);
                            }
                            let n = (bits - i * 32).min(32) as u32;
                            probe.jtag.tms_sequence(word, n);
                        }
                    }
                }
                (2 + bytes, 2)
            }
            id::SWD_CONFIGURE if !short(2) => {
                probe.swd.config.turnaround = (req[1] & 0x03) + 1;
                probe.swd.config.data_phase = req[1] & 0x04 != 0;
                resp[1] = OK;
                (2, 2)
            }
            id::SWD_SEQUENCE if !short(2) => self.swd_sequence(probe, req, resp),
            id::JTAG_SEQUENCE if !short(2) => self.jtag_sequence(probe, req, resp),
            id::JTAG_CONFIGURE if !short(2) => {
                let count = usize::from(req[1]);
                if count == 0 || count > crate::jtag::MAX_DEVICES || short(2 + count) {
                    resp[1] = ERROR;
                    return (req.len(), 2);
                }
                probe.jtag.chain.count = count as u8;
                probe.jtag.chain.index = 0;
                probe.jtag.chain.ir_len[..count].copy_from_slice(&req[2..2 + count]);
                resp[1] = OK;
                (2 + count, 2)
            }
            id::JTAG_IDCODE if !short(2) => {
                if probe.mode() != Mode::Jtag || req[1] >= probe.jtag.chain.count {
                    resp[1] = ERROR;
                    return (2, 2);
                }
                probe.jtag.chain.index = req[1];
                let idcode = probe.jtag.read_idcode();
                resp[1] = OK;
                resp[2..6].copy_from_slice(&idcode.to_le_bytes());
                (2, 6)
            }
            id::SWO_TRANSPORT if !short(2) => {
                self.swo_transport = match req[1] {
                    1 => SwoTransport::Command,
                    2 => SwoTransport::Endpoint,
                    _ => SwoTransport::None,
                };
                resp[1] = if req[1] <= 2 { OK } else { ERROR };
                (2, 2)
            }
            id::SWO_MODE if !short(2) => {
                // 0 off, 1 UART (NRZ). Manchester (2) needs timer capture, not done yet.
                resp[1] = if req[1] <= 1 { OK } else { ERROR };
                (2, 2)
            }
            id::SWO_BAUDRATE if !short(5) => {
                let baud = swo.set_baud(u32_at(req, 1));
                resp[1..5].copy_from_slice(&baud.to_le_bytes());
                (5, 5)
            }
            id::SWO_CONTROL if !short(2) => {
                if req[1] != 0 {
                    swo.start();
                } else {
                    swo.stop();
                }
                resp[1] = OK;
                (2, 2)
            }
            id::SWO_STATUS => {
                resp[2..6].copy_from_slice(&(swo.available() as u32).to_le_bytes());
                resp[1] = swo_status(swo);
                (1, 6)
            }
            id::SWO_EXTENDED_STATUS if !short(2) => {
                resp[2..6].copy_from_slice(&(swo.available() as u32).to_le_bytes());
                resp[1] = swo_status(swo);
                // Index and timestamp aren't tracked.
                resp[6..14].fill(0);
                (2, 14)
            }
            id::SWO_DATA if !short(3) => {
                let max = usize::from(u16_at(req, 1)).min(resp.len() - 4);
                let n = swo.read(&mut resp[4..4 + max]);
                resp[1] = swo_status(swo);
                resp[2..4].copy_from_slice(&(n as u16).to_le_bytes());
                (3, 4 + n)
            }
            // Queued commands are run at once, as if they had been sent with
            // DAP_ExecuteCommands; the answer is the same, only sooner.
            id::EXECUTE_COMMANDS | id::QUEUE_COMMANDS if !short(2) => {
                let count = req[1];
                resp[0] = id::EXECUTE_COMMANDS;
                let mut rin = 2;
                let mut rout = 2;
                let mut ran = 0;
                for _ in 0..count {
                    // Commands with fixed-size answers write them without checking the
                    // space left, so stop once less than the longest such answer remains.
                    // Transfers and sequences check their own variable-length answers.
                    if rin >= req.len() || resp.len() - rout < MIN_NESTED_SPACE {
                        break;
                    }
                    let (used, made) = self.command(probe, swo, &req[rin..], &mut resp[rout..]);
                    if used == 0 {
                        break;
                    }
                    rin += used;
                    rout += made;
                    ran += 1;
                }
                // Report how many commands actually ran, which is fewer than asked if the
                // request or the answer space ran out.
                resp[1] = ran;
                (rin, rout)
            }
            id::VENDOR_TARGET_POWER if !short(2) => {
                resp[1] = match power::set_target_power_blocking(req[1] != 0) {
                    Ok(()) => OK,
                    Err(_) => ERROR,
                };
                resp[2..4].copy_from_slice(&power::vtref_mv().to_le_bytes());
                (2, 4)
            }
            id::VENDOR_VOLTAGES => {
                resp[1..3].copy_from_slice(&power::vtref_mv().to_le_bytes());
                resp[3..5].copy_from_slice(&power::nreset_mv().to_le_bytes());
                (1, 5)
            }
            id::VENDOR_SWD_SAMPLE_LATE if !short(2) => {
                probe.swd.set_sample_late(req[1] != 0);
                resp[1] = OK;
                (2, 2)
            }
            id::VENDOR_BOOTLOADER => {
                probe.disconnect();
                self.after = After::EnterBootloader;
                resp[1] = OK;
                (1, 2)
            }
            _ => {
                // Unknown or truncated command: the specification's answer is 0xFF.
                resp[0] = ERROR;
                (req.len(), 1)
            }
        }
    }

    fn info(&self, which: u8, resp: &mut [u8]) -> usize {
        match which {
            0x01 => info_str(resp, crate::usb::MANUFACTURER),
            0x02 => info_str(resp, crate::usb::PRODUCT),
            0x03 => info_str(resp, crate::usb::serial_number()),
            0x04 => info_str(resp, "2.1.1"),
            0x09 => info_str(resp, env!("CARGO_PKG_VERSION")),
            0xF0 => {
                // SWD, JTAG, SWO UART, atomic commands, SWO streaming; no UART commands
                // (the VCOM is a separate CDC interface).
                resp[1] = 1;
                resp[2] = 0b0101_0111;
                3
            }
            0xFD => {
                resp[1] = 4;
                resp[2..6].copy_from_slice(&(swo::RING_LEN as u32).to_le_bytes());
                6
            }
            0xFE => {
                resp[1] = 1;
                resp[2] = PACKET_COUNT;
                3
            }
            0xFF => {
                resp[1] = 2;
                resp[2..4].copy_from_slice(&(PACKET_SIZE as u16).to_le_bytes());
                4
            }
            _ => {
                resp[1] = 0;
                2
            }
        }
    }

    fn transfer(&mut self, probe: &mut Probe, req: &[u8], resp: &mut [u8]) -> (usize, usize) {
        let count = usize::from(req[2]);
        // Find where the requests end first, so the consumed length is right even if the
        // batch stops early.
        let mut end = 3;
        let mut reads = 0;
        for _ in 0..count {
            let Some(&r) = req.get(end) else {
                resp[1] = 0;
                resp[2] = ERROR;
                return (req.len(), 3);
            };
            let has_data = r & 0x02 == 0 || r & 0x30 != 0;
            if !has_data {
                reads += 1;
            }
            end += 1 + if has_data { 4 } else { 0 };
        }
        if end > req.len() {
            resp[1] = 0;
            resp[2] = ERROR;
            return (req.len(), 3);
        }
        // Every plain read answers with four bytes. If they would not all fit (possible
        // inside DAP_ExecuteCommands, where earlier answers have used part of the packet),
        // refuse the batch before touching the target rather than run reads whose values
        // would have to be dropped.
        if 3 + reads * 4 > resp.len() {
            resp[1] = 0;
            resp[2] = ERROR;
            return (end, 3);
        }
        if !probe.select_device(req[1]) {
            resp[1] = 0;
            resp[2] = ERROR;
            return (end, 3);
        }

        let mut pos = 3;
        let ops = (0..count).map(|_| {
            let r = req[pos];
            pos += 1;
            let has_data = r & 0x02 == 0 || r & 0x30 != 0;
            let data = if has_data {
                let v = u32_at(req, pos);
                pos += 4;
                v
            } else {
                0
            };
            Op { request: r, data }
        });
        let mut out = 3;
        let result = probe.run_batch(ops, |value| {
            resp[out..out + 4].copy_from_slice(&value.to_le_bytes());
            out += 4;
        });
        resp[1] = result.completed as u8;
        resp[2] = result.ack as u8;
        (end, out)
    }

    fn transfer_block(&mut self, probe: &mut Probe, req: &[u8], resp: &mut [u8]) -> (usize, usize) {
        let count = usize::from(u16_at(req, 2));
        let r = req[4] & 0x0F;
        let write = r & 0x02 == 0;
        let end = 5 + if write { count * 4 } else { 0 };
        if end > req.len() {
            resp[1..3].fill(0);
            resp[3] = ERROR;
            return (req.len(), 4);
        }
        // As in `transfer`: a read block whose values would not fit is refused before
        // anything runs, instead of reading words that could not be returned.
        if !write && 4 + count * 4 > resp.len() {
            resp[1..3].fill(0);
            resp[3] = ERROR;
            return (end, 4);
        }
        if !probe.select_device(req[1]) {
            resp[1..3].fill(0);
            resp[3] = ERROR;
            return (end, 4);
        }
        let ops = (0..count).map(|i| Op {
            request: r,
            data: if write { u32_at(req, 5 + i * 4) } else { 0 },
        });
        let mut out = 4;
        let result = probe.run_batch(ops, |value| {
            resp[out..out + 4].copy_from_slice(&value.to_le_bytes());
            out += 4;
        });
        resp[1..3].copy_from_slice(&result.completed.to_le_bytes());
        resp[3] = result.ack as u8;
        (end, out)
    }

    fn swd_sequence(&mut self, probe: &mut Probe, req: &[u8], resp: &mut [u8]) -> (usize, usize) {
        let Some((end, out)) = sequence_extent(req, false).filter(|&(_, out)| out <= resp.len())
        else {
            resp[1] = ERROR;
            return (req.len(), 2);
        };
        // Without a session in this mode SPI1 is off and SWDIO is not the probe's.
        if probe.mode() != Mode::Swd {
            resp[1] = ERROR;
            return (end, 2);
        }
        let mut rin = 2;
        let mut rout = 2;
        for _ in 0..req[1] {
            let info = req[rin];
            rin += 1;
            let bits = sequence_bits(info);
            let bytes = bits.div_ceil(8);
            if info & 0x80 != 0 {
                probe.swd.sequence_in(&mut resp[rout..rout + bytes], bits);
                rout += bytes;
            } else {
                probe.swd.sequence(&req[rin..rin + bytes], bits);
                rin += bytes;
            }
        }
        resp[1] = OK;
        (end, out)
    }

    fn jtag_sequence(&mut self, probe: &mut Probe, req: &[u8], resp: &mut [u8]) -> (usize, usize) {
        let Some((end, out)) = sequence_extent(req, true).filter(|&(_, out)| out <= resp.len())
        else {
            resp[1] = ERROR;
            return (req.len(), 2);
        };
        // Without a session in this mode the pins are not JTAG's.
        if probe.mode() != Mode::Jtag {
            resp[1] = ERROR;
            return (end, 2);
        }
        let mut rin = 2;
        let mut rout = 2;
        for _ in 0..req[1] {
            let info = req[rin];
            rin += 1;
            let bytes = sequence_bits(info).div_ceil(8);
            let mut tdi = [0u8; 8];
            tdi[..bytes].copy_from_slice(&req[rin..rin + bytes]);
            rin += bytes;
            let tdo = probe.jtag.raw_sequence(info, u64::from_le_bytes(tdi));
            if info & 0x80 != 0 {
                resp[rout..rout + bytes].copy_from_slice(&tdo.to_le_bytes()[..bytes]);
                rout += bytes;
            }
        }
        resp[1] = OK;
        (end, out)
    }
}

/// `DAP_SWO_Status` status byte: bit 0 capture active, bit 6 stream error, bit 7 overrun.
/// Ask after reading the buffer or its fill level, which is when an overrun is found.
fn swo_status(swo: &mut Swo) -> u8 {
    u8::from(swo.running()) | if swo.take_overrun() { 0x80 } else { 0 }
}

/// `DAP_SWJ_Pins`: drives the selected pins to the given levels. Only pins that the active
/// mode leaves as GPIOs, plus nRESET and nTRST, can be driven.
fn swj_pins(probe: &Probe, value: u8, select: u8) {
    const SWCLK_TCK: u8 = 1 << 0;
    const SWDIO_TMS: u8 = 1 << 1;
    const TDI_BIT: u8 = 1 << 2;
    const NTRST_BIT: u8 = 1 << 5;
    const NRESET_BIT: u8 = 1 << 7;
    if select & NRESET_BIT != 0 {
        // Q4 pulls nRESET low while PC8 is high.
        NRST_DRIVE.set(value & NRESET_BIT == 0);
    }
    if select & NTRST_BIT != 0 && probe.mode() != Mode::Off {
        NTRST.set(value & NTRST_BIT != 0);
    }
    match probe.mode() {
        Mode::Swd => {
            if select & SWCLK_TCK != 0 {
                SWCLK.set(value & SWCLK_TCK != 0);
            }
            if select & SWDIO_TMS != 0 {
                board::SWDIO_OUT.set(value & SWDIO_TMS != 0);
            }
        }
        Mode::Jtag => {
            if select & SWCLK_TCK != 0 {
                board::TCK.set(value & SWCLK_TCK != 0);
            }
            if select & SWDIO_TMS != 0 {
                board::SWDIO_OUT.set(value & SWDIO_TMS != 0);
            }
            if select & TDI_BIT != 0 {
                TDI.set(value & TDI_BIT != 0);
            }
        }
        Mode::Off => {}
    }
}

/// `DAP_SWJ_Pins` answer: the levels on the MCU side of the translators.
fn read_pins() -> u8 {
    let mut pins = 0;
    pins |= u8::from(SWCLK.is_high());
    pins |= u8::from(SWDIO_IN.is_high()) << 1;
    pins |= u8::from(TDI.is_high()) << 2;
    pins |= u8::from(TDO.is_high()) << 3;
    pins |= u8::from(NTRST.is_high()) << 5;
    // nRESET is only visible through its divider; count it high above half of VTREF.
    pins |= u8::from(u32::from(power::nreset_mv()) * 2 > u32::from(power::vtref_mv())) << 7;
    pins
}
