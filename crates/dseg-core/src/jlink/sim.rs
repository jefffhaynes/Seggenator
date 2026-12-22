//! An emulated J-Link in front of any [`Probe`], usually a
//! [`SimTarget`](crate::sim::SimTarget), so that [`JLink`](super::JLink) can be tested end
//! to end without hardware.
//!
//! [`JLinkSim`] answers the commands [`JLink`](super::JLink) sends the way SEGGER's
//! protocol manual describes them, and clocks `HW_JTAG3` cycles into a wire-level SW-DP
//! ([`SwdWire`]), so every request, turnaround, acknowledge and data bit the host builds
//! is checked the way a target would check it. It reports SWDIO the way a J-Link does,
//! sampled just after each rising edge, so a bit the target drives shows up one cycle
//! earlier than a probe sampling before the edge would see it. With JTAG selected, it
//! passes `HW_JTAG3` cycles to the probe behind it as TMS, TDI and TDO
//! ([`Probe::jtag_sequence`]), sampled on the rising edge. Like a J-Link, it takes no new command
//! until the reply to the last one has been read, and it fails a `HW_JTAG3` command larger
//! than its buffer. Selecting an interface resets its clock, as on a J-Link.

use std::collections::VecDeque;

use super::{JLinkTransport, cap, cmd, interface};
use crate::jtag::{JtagRun, bit, set_bit};
use crate::swd::Cycles;
use crate::swd::sim::SwdWire;
use crate::{Error, Probe, Result};

/// Firmware string of the emulated probe.
pub const FIRMWARE: &str = "J-Link V11 compiled Dec 20 2026 12:00:00 (emulated)";

/// `GET_HW_VERSION` of the emulated probe: a J-Link V11.00.
pub const HW_VERSION: u32 = 11_00_00;

/// `GET_SPEEDS` of the emulated probe: 60 MHz divided by at least 4, so 15 MHz at most.
pub const BASE_HZ: u32 = 60_000_000;
const MIN_DIVIDER: u16 = 4;

/// `GET_MAX_MEM_BLOCK` of the emulated probe by default, in bytes.
pub const MAX_MEM_BLOCK: u32 = 11_608;

/// `HW_JTAG3` status for a command larger than the probe's buffer.
const STATUS_TOO_LARGE: u8 = 6;

/// `HW_JTAG3` status the emulated probe gives JTAG cycles that the target behind it cannot
/// take, such as an SWD-only simulated target.
const STATUS_NO_JTAG: u8 = 1;

/// An emulated J-Link. See the [module docs](self).
#[derive(Debug)]
pub struct JLinkSim<P> {
    wire: SwdWire<P>,
    replies: VecDeque<u8>,
    caps: u32,
    interfaces: u32,
    interface: u32,
    speed_khz: u16,
    max_mem_block: u32,
    reset_asserted: bool,
    commands: Vec<u8>,
    jtag3_cycles: Vec<usize>,
}

impl<P: Probe> JLinkSim<P> {
    /// A J-Link V11 in front of `probe`, with JTAG selected.
    pub fn new(probe: P) -> Self {
        let caps = (1 << 0)
            | (1 << cap::GET_HW_VERSION)
            | (1 << cap::SPEED_INFO)
            | (1 << cap::GET_MAX_BLOCK_SIZE)
            | (1 << cap::SELECT_IF)
            | (1 << cap::GET_CAPS_EX);
        Self {
            wire: SwdWire::new(probe),
            replies: VecDeque::new(),
            caps,
            interfaces: (1 << interface::JTAG) | (1 << interface::SWD),
            interface: u32::from(interface::JTAG),
            speed_khz: 0,
            max_mem_block: MAX_MEM_BLOCK,
            reset_asserted: false,
            commands: Vec::new(),
            jtag3_cycles: Vec::new(),
        }
    }

    /// Reports a smaller (or larger) buffer, to make the host split its cycles further.
    pub fn with_max_mem_block(mut self, bytes: u32) -> Self {
        self.max_mem_block = bytes;
        self
    }

    /// Reports `caps` from `GET_CAPS` instead, as an older or more limited J-Link would.
    pub fn with_caps(mut self, caps: u32) -> Self {
        self.caps = caps;
        self
    }

    /// Offers only the interfaces in `mask`, one bit per interface number.
    pub fn with_interfaces(mut self, mask: u32) -> Self {
        self.interfaces = mask;
        self
    }

    /// The wire-level debug port, for its counters and WAIT injection.
    pub fn wire(&mut self) -> &mut SwdWire<P> {
        &mut self.wire
    }

    /// The probe behind the debug port.
    pub fn probe(&mut self) -> &mut P {
        self.wire.probe()
    }

    /// The code of every command received, in order.
    pub fn commands(&self) -> &[u8] {
        &self.commands
    }

    /// The cycle count of every `HW_JTAG3` command received, in order.
    pub fn jtag3_cycles(&self) -> &[usize] {
        &self.jtag3_cycles
    }

    /// The SWD clock last set, in kHz; 0 after selecting an interface.
    pub fn speed_khz(&self) -> u16 {
        self.speed_khz
    }

    /// The selected interface.
    pub fn interface(&self) -> u32 {
        self.interface
    }

    /// Whether nRESET is driven low.
    pub fn reset_asserted(&self) -> bool {
        self.reset_asserted
    }

    fn reply(&mut self, bytes: &[u8]) {
        self.replies.extend(bytes);
    }

    fn reply_u32(&mut self, value: u32) {
        self.reply(&value.to_le_bytes());
    }

    fn jtag3(&mut self, command: &[u8]) -> Result<()> {
        let count = usize::from(u16::from_le_bytes([command[2], command[3]]));
        let bytes = count.div_ceil(8);
        if command.len() != 4 + 2 * bytes {
            return Err(Error::Transport(format!(
                "a HW_JTAG3 command for {count} cycles has {} bytes, not {}",
                command.len(),
                4 + 2 * bytes
            )));
        }
        self.jtag3_cycles.push(count);
        let usable = self.interface == u32::from(interface::SWD)
            || self.interface == u32::from(interface::JTAG);
        if command.len() > self.max_mem_block as usize || !usable {
            let mut reply = vec![0u8; bytes];
            reply.push(STATUS_TOO_LARGE);
            self.reply(&reply);
            return Ok(());
        }
        if self.interface == u32::from(interface::JTAG) {
            let tms = &command[4..4 + bytes];
            let tdi = &command[4 + bytes..];
            // One captured run per stretch of equal TMS.
            let mut runs: Vec<JtagRun> = Vec::new();
            for i in 0..count {
                let level = bit(tms, i);
                match runs.last_mut() {
                    Some(run) if run.tms == level => {
                        let n = run.cycles;
                        if n % 8 == 0 {
                            run.tdi.push(0);
                        }
                        set_bit(&mut run.tdi, n, bit(tdi, i));
                        run.cycles += 1;
                    }
                    _ => runs.push(JtagRun::shift(1, level, vec![u8::from(bit(tdi, i))], true)),
                }
            }
            let Ok(tdo) = self.wire.probe().jtag_sequence(&runs) else {
                let mut reply = vec![0u8; bytes];
                reply.push(STATUS_NO_JTAG);
                self.reply(&reply);
                return Ok(());
            };
            let mut reply = vec![0u8; bytes];
            let mut at = 0;
            for (run, data) in runs.iter().zip(&tdo) {
                for i in 0..run.cycles {
                    set_bit(&mut reply, at + i, bit(data, i));
                }
                at += run.cycles;
            }
            reply.push(0);
            self.reply(&reply);
            return Ok(());
        }
        let cycles = Cycles::from_packed(count, &command[4..4 + bytes], &command[4 + bytes..]);
        let mut reply = self.wire.clock_after_rising_edge(&cycles);
        reply.push(0);
        self.reply(&reply);
        Ok(())
    }

    fn malformed(code: u8) -> Error {
        Error::Transport(format!("command {code:#04x} has the wrong length"))
    }
}

impl<P: Probe> JLinkTransport for JLinkSim<P> {
    fn write(&mut self, command: &[u8]) -> Result<()> {
        if !self.replies.is_empty() {
            return Err(Error::Transport(format!(
                "the J-Link takes no command until the {} bytes of reply it holds are read",
                self.replies.len()
            )));
        }
        let Some(&code) = command.first() else {
            return Err(Error::Transport("an empty command".into()));
        };
        self.commands.push(code);
        let expect = |len: usize| {
            if command.len() == len {
                Ok(())
            } else {
                Err(Self::malformed(code))
            }
        };
        match code {
            cmd::VERSION => {
                expect(1)?;
                let mut text = [0u8; 0x70];
                text[..FIRMWARE.len()].copy_from_slice(FIRMWARE.as_bytes());
                self.reply(&0x70u16.to_le_bytes());
                self.reply(&text);
            }
            cmd::GET_CAPS => {
                expect(1)?;
                self.reply_u32(self.caps);
            }
            cmd::GET_CAPS_EX => {
                expect(1)?;
                let mut ex = [0u8; 32];
                ex[..4].copy_from_slice(&self.caps.to_le_bytes());
                self.reply(&ex);
            }
            cmd::GET_HW_VERSION => {
                expect(1)?;
                self.reply_u32(HW_VERSION);
            }
            cmd::GET_SPEEDS => {
                expect(1)?;
                self.reply(&BASE_HZ.to_le_bytes());
                self.reply(&MIN_DIVIDER.to_le_bytes());
            }
            cmd::GET_MAX_MEM_BLOCK => {
                expect(1)?;
                self.reply_u32(self.max_mem_block);
            }
            cmd::SET_SPEED => {
                expect(3)?;
                self.speed_khz = u16::from_le_bytes([command[1], command[2]]);
            }
            cmd::SELECT_IF => {
                expect(2)?;
                match command[1] {
                    cmd::SELECT_IF_LIST => self.reply_u32(self.interfaces),
                    cmd::SELECT_IF_CURRENT => self.reply_u32(self.interface),
                    n if self.interfaces & (1 << n.min(31)) != 0 => {
                        let previous = self.interface;
                        self.interface = u32::from(n);
                        if n == interface::JTAG {
                            // A JTAG chain behind the probe needs to know its pins are
                            // driven; an SWD target refuses and is driven through the
                            // wire-level debug port instead.
                            let _ = self.wire.probe().connect(dseg_proto::Wire::Jtag);
                        }
                        self.speed_khz = 0;
                        self.reply_u32(previous);
                    }
                    _ => self.reply_u32(self.interface),
                }
            }
            cmd::GET_STATE => {
                expect(1)?;
                let millivolts = self.wire.probe().target_voltage().unwrap_or(0);
                self.reply(&millivolts.to_le_bytes());
                // TCK, TDI, TDO, TMS, nRESET, nTRST.
                self.reply(&[0, 0, 1, 1, u8::from(!self.reset_asserted), 1]);
            }
            cmd::HW_RESET0 | cmd::HW_RESET1 => {
                expect(1)?;
                self.reset_asserted = code == cmd::HW_RESET0;
                let _ = self.wire.probe().set_reset(self.reset_asserted);
            }
            cmd::HW_JTAG3 => {
                if command.len() < 4 {
                    return Err(Self::malformed(code));
                }
                self.jtag3(command)?;
            }
            other => {
                return Err(Error::Transport(format!(
                    "the emulated J-Link does not know command {other:#04x}"
                )));
            }
        }
        Ok(())
    }

    fn read(&mut self, reply: &mut [u8]) -> Result<()> {
        if self.replies.len() < reply.len() {
            return Err(Error::Transport(format!(
                "the J-Link sent {} bytes of reply where {} were expected",
                self.replies.len(),
                reply.len()
            )));
        }
        for byte in reply.iter_mut() {
            *byte = self.replies.pop_front().unwrap_or(0);
        }
        Ok(())
    }
}
