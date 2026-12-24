//! A simulated JTAG scan chain behind the [`Probe`] trait, for tests of the host's JTAG
//! layer ([`crate::jtag`]) and of the debug transports built on it.
//!
//! [`SimChain`] clocks the cycles of [`Probe::jtag_sequence`] through a TAP controller and
//! a chain of [`SimTap`] devices, device 0 nearest the probe's TDO pin. It follows IEEE
//! 1149.1 where host code is easy to get wrong:
//!
//! - Capture-IR loads each device's capture value, whose low two bits are binary 01, and
//!   Capture-DR loads the register the current instruction selects.
//! - A TAP shifts on every rising edge it spends in Shift-IR or Shift-DR, the edge that
//!   leaves for Exit1 included, so the last bit of a scan goes with TMS high.
//! - Instructions and data take effect only on entering Update-IR or Update-DR; leaving
//!   through Pause changes nothing until Update.
//! - Test-Logic-Reset selects IDCODE, or BYPASS on a device without an IDCODE register.
//!
//! TDO reads high outside the Shift states, like an undriven line with a pull-up.
//! [`SimChain::stuck_tdo`] holds TDO at one level instead, as when no target is connected,
//! and so does a device without power ([`SimTap::unpowered`]).
//! [`Probe::swj_sequence`] clocks its bits on TMS, as CMSIS-DAP's `DAP_SWJ_Sequence`
//! does in JTAG mode.

use std::fmt;

use dseg_proto::{Capabilities, FirmwareVersion, ProbeInfo, Status, TransferOp, Wire};

use crate::jtag::{JtagRun, TapState, bit, set_bit};
use crate::{Error, Probe, Result};

/// One device on a [`SimChain`].
pub trait SimTap: fmt::Debug + Send {
    /// Length of the instruction register in bits, 2 to 64.
    fn ir_len(&self) -> usize;

    /// The value Capture-IR loads. Its low two bits must be binary 01.
    fn capture_ir(&self) -> u64 {
        0b01
    }

    /// The instruction Test-Logic-Reset loads: IDCODE, or BYPASS (all ones) for a device
    /// without an IDCODE register.
    fn reset_instruction(&self) -> u64;

    /// Length of the data register `instruction` selects; 1 for BYPASS.
    fn dr_len(&self, instruction: u64) -> usize;

    /// The value Capture-DR loads into the register `instruction` selects, least
    /// significant bit first, [`dr_len`](Self::dr_len) bits long.
    fn capture_dr(&mut self, instruction: u64) -> Vec<bool>;

    /// Update-DR: the bits shifted into the register `instruction` selects.
    fn update_dr(&mut self, instruction: u64, bits: &[bool]) {
        let _ = (instruction, bits);
    }

    /// Update-IR: the instruction just loaded.
    fn update_ir(&mut self, instruction: u64) {
        let _ = instruction;
    }

    /// Test-Logic-Reset.
    fn reset(&mut self) {}

    /// One TCK cycle in Run-Test/Idle, the time a device gets to act on an update before
    /// the next scan.
    fn idle(&mut self) {}

    /// The level TDO reads at while the device has no power, or `None` while it has. The
    /// TAPs then keep no state, and start from Test-Logic-Reset once every device has power.
    fn unpowered(&self) -> Option<bool> {
        None
    }

    /// The probe asserts or releases the chip's reset line.
    fn set_reset_line(&mut self, asserted: bool) {
        let _ = asserted;
    }
}

/// A device with BYPASS, an IDCODE register if it has an IDCODE, and optionally a
/// read-write data register: what a CPU's TAP looks like from the chain.
#[derive(Clone, Debug)]
pub struct BasicTap {
    ir_len: usize,
    idcode: Option<u32>,
    idcode_instruction: u64,
    capture_ir: u64,
    user: Option<(u64, Vec<bool>)>,
}

impl BasicTap {
    /// A device with an `ir_len`-bit instruction register and IDCODE `idcode`, selected by
    /// instruction 1.
    pub fn new(ir_len: usize, idcode: u32) -> Self {
        Self {
            ir_len,
            idcode: Some(idcode),
            idcode_instruction: 1,
            capture_ir: 0b01,
            user: None,
        }
    }

    /// A device with no IDCODE register: reset selects BYPASS.
    pub fn without_idcode(ir_len: usize) -> Self {
        Self {
            idcode: None,
            ..Self::new(ir_len, 0)
        }
    }

    /// Selects IDCODE with `instruction` instead of 1.
    pub fn with_idcode_instruction(mut self, instruction: u64) -> Self {
        self.idcode_instruction = instruction;
        self
    }

    /// Captures `value` in Capture-IR instead of binary 01. Its low two bits should be 01.
    pub fn with_capture_ir(mut self, value: u64) -> Self {
        self.capture_ir = value;
        self
    }

    /// Adds a `len`-bit data register, selected by `instruction`, that keeps what Update-DR
    /// puts in it and captures it back.
    pub fn with_user_register(mut self, instruction: u64, len: usize) -> Self {
        self.user = Some((instruction, vec![false; len]));
        self
    }

    fn bypass(&self) -> u64 {
        if self.ir_len >= 64 {
            u64::MAX
        } else {
            (1 << self.ir_len) - 1
        }
    }
}

impl SimTap for BasicTap {
    fn ir_len(&self) -> usize {
        self.ir_len
    }

    fn capture_ir(&self) -> u64 {
        self.capture_ir
    }

    fn reset_instruction(&self) -> u64 {
        match self.idcode {
            Some(_) => self.idcode_instruction,
            None => self.bypass(),
        }
    }

    fn dr_len(&self, instruction: u64) -> usize {
        match (&self.user, self.idcode) {
            (Some((user, bits)), _) if *user == instruction => bits.len(),
            (_, Some(_)) if instruction == self.idcode_instruction => 32,
            _ => 1,
        }
    }

    fn capture_dr(&mut self, instruction: u64) -> Vec<bool> {
        match (&self.user, self.idcode) {
            (Some((user, bits)), _) if *user == instruction => bits.clone(),
            (_, Some(idcode)) if instruction == self.idcode_instruction => {
                (0..32).map(|i| idcode >> i & 1 != 0).collect()
            }
            _ => vec![false],
        }
    }

    fn update_dr(&mut self, instruction: u64, bits: &[bool]) {
        if let Some((user, register)) = &mut self.user
            && *user == instruction
        {
            register.copy_from_slice(bits);
        }
    }
}

/// A simulated JTAG scan chain. See the [module docs](self).
#[derive(Debug)]
pub struct SimChain {
    taps: Vec<Box<dyn SimTap>>,
    state: TapState,
    instructions: Vec<u64>,
    shift: Vec<Vec<bool>>,
    connected: bool,
    stuck_tdo: Option<bool>,
    cycles: usize,
    clock_hz: u32,
}

impl SimChain {
    /// A chain of `taps`, device 0 nearest the probe's TDO, powered up in
    /// Test-Logic-Reset.
    pub fn new(taps: Vec<Box<dyn SimTap>>) -> Self {
        let mut chain = Self {
            instructions: vec![0; taps.len()],
            shift: vec![Vec::new(); taps.len()],
            taps,
            state: TapState::TestLogicReset,
            connected: false,
            stuck_tdo: None,
            cycles: 0,
            clock_hz: 1_000_000,
        };
        chain.reset_taps();
        chain
    }

    /// Holds TDO at `level` whatever the chain does.
    pub fn stuck_tdo(mut self, level: bool) -> Self {
        self.stuck_tdo = Some(level);
        self
    }

    /// The state the TAP controllers are in.
    pub fn state(&self) -> TapState {
        self.state
    }

    /// The instruction device `index` holds.
    pub fn instruction(&self, index: usize) -> u64 {
        self.instructions[index]
    }

    /// TCK cycles clocked so far.
    pub fn cycles(&self) -> usize {
        self.cycles
    }

    fn reset_taps(&mut self) {
        for (tap, instruction) in self.taps.iter_mut().zip(&mut self.instructions) {
            tap.reset();
            *instruction = tap.reset_instruction();
        }
    }

    /// The level TDO takes on a falling TCK edge in the current state: what a probe that is
    /// simulated down to its pins samples on the rising edge after it.
    pub fn tdo(&self) -> bool {
        let level = match self.state {
            _ if self.stuck_tdo.is_some() => self.stuck_tdo,
            _ if self.taps.iter().any(|tap| tap.unpowered().is_some()) => {
                self.taps.iter().find_map(|tap| tap.unpowered())
            }
            TapState::ShiftIr | TapState::ShiftDr => {
                self.shift.iter().find_map(|shift| shift.first().copied())
            }
            _ => None,
        };
        level.unwrap_or(true)
    }

    /// One rising TCK edge with TMS and TDI at the given levels; returns TDO as the probe
    /// samples it on that edge.
    pub fn clock_cycle(&mut self, tms: bool, tdi: bool) -> bool {
        self.cycles += 1;
        if let Some(level) = self.taps.iter().find_map(|tap| tap.unpowered()) {
            self.state = TapState::TestLogicReset;
            self.reset_taps();
            return self.stuck_tdo.unwrap_or(level);
        }
        let mut tdo = true;
        match self.state {
            TapState::RunTestIdle => {
                for tap in &mut self.taps {
                    tap.idle();
                }
            }
            TapState::CaptureIr => {
                for (tap, shift) in self.taps.iter().zip(&mut self.shift) {
                    let value = tap.capture_ir();
                    *shift = (0..tap.ir_len()).map(|i| value >> i & 1 != 0).collect();
                }
            }
            TapState::CaptureDr => {
                for ((tap, shift), &instruction) in self
                    .taps
                    .iter_mut()
                    .zip(&mut self.shift)
                    .zip(&self.instructions)
                {
                    *shift = tap.capture_dr(instruction);
                }
            }
            TapState::ShiftIr | TapState::ShiftDr => {
                // Each register moves one place toward TDO: the device nearest TDI takes
                // TDI, every other device the bit its neighbour shifts out, and device 0's
                // bit goes out on TDO.
                let mut carry = tdi;
                for shift in self.shift.iter_mut().rev() {
                    if shift.is_empty() {
                        continue;
                    }
                    let out = shift.remove(0);
                    shift.push(carry);
                    carry = out;
                }
                tdo = carry;
            }
            _ => {}
        }
        let next = self.state.next(tms);
        match next {
            TapState::UpdateIr => {
                for ((tap, shift), instruction) in self
                    .taps
                    .iter_mut()
                    .zip(&self.shift)
                    .zip(&mut self.instructions)
                {
                    *instruction = shift
                        .iter()
                        .enumerate()
                        .fold(0, |v, (i, &b)| v | u64::from(b) << i);
                    tap.update_ir(*instruction);
                }
            }
            TapState::UpdateDr => {
                for ((tap, shift), &instruction) in self
                    .taps
                    .iter_mut()
                    .zip(&self.shift)
                    .zip(&self.instructions)
                {
                    if shift.len() == tap.dr_len(instruction) {
                        tap.update_dr(instruction, shift);
                    }
                }
            }
            TapState::TestLogicReset => self.reset_taps(),
            _ => {}
        }
        self.state = next;
        self.stuck_tdo.unwrap_or(tdo)
    }
}

impl Probe for SimChain {
    fn info(&mut self) -> Result<ProbeInfo> {
        Ok(ProbeInfo {
            firmware: FirmwareVersion {
                major: 0,
                minor: 1,
                patch: 0,
            },
            capabilities: Capabilities::JTAG | Capabilities::VOLTAGE_SENSE,
            max_frame_len: 256,
        })
    }

    fn set_clock(&mut self, hz: u32) -> Result<u32> {
        self.clock_hz = hz.clamp(1_000, 50_000_000);
        Ok(self.clock_hz)
    }

    fn connect(&mut self, wire: Wire) -> Result<()> {
        match wire {
            Wire::Jtag => {
                self.connected = true;
                Ok(())
            }
            Wire::Swd => Err(Error::ProbeStatus(Status::Unsupported)),
        }
    }

    fn disconnect(&mut self) -> Result<()> {
        self.connected = false;
        Ok(())
    }

    fn swj_sequence(&mut self, bit_count: u16, bits: &[u8]) -> Result<()> {
        if !self.connected {
            return Err(Error::ProbeStatus(Status::NotConnected));
        }
        for i in 0..usize::from(bit_count) {
            self.clock_cycle(bit(bits, i), false);
        }
        Ok(())
    }

    fn transfer(&mut self, _ops: &[TransferOp], _reads: &mut Vec<u32>) -> Result<()> {
        Err(Error::ProbeStatus(Status::Unsupported))
    }

    fn set_reset(&mut self, asserted: bool) -> Result<()> {
        for tap in &mut self.taps {
            tap.set_reset_line(asserted);
        }
        Ok(())
    }

    fn target_voltage(&mut self) -> Result<u16> {
        Ok(3300)
    }

    fn jtag_sequence(&mut self, runs: &[JtagRun]) -> Result<Vec<Vec<u8>>> {
        if !self.connected {
            return Err(Error::ProbeStatus(Status::NotConnected));
        }
        Ok(runs
            .iter()
            .map(|run| {
                let mut tdo = vec![
                    0u8;
                    if run.capture {
                        run.cycles.div_ceil(8)
                    } else {
                        0
                    }
                ];
                for i in 0..run.cycles {
                    let level = self.clock_cycle(run.tms, run.tdi_bit(i));
                    if run.capture {
                        set_bit(&mut tdo, i, level);
                    }
                }
                tdo
            })
            .collect())
    }
}
