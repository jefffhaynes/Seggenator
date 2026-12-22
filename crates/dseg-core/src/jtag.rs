//! IEEE 1149.1 JTAG on the host: the TAP state machine, scans built from a probe's raw
//! JTAG cycles, and discovery of the devices on a scan chain.
//!
//! A probe clocks JTAG through [`Probe::jtag_sequence`]: runs of TCK cycles, each with TMS
//! held at one level, TDI taken from a bit string and TDO captured on request. Everything
//! above that lives here, on the host, so that every probe that can clock raw cycles
//! (CMSIS-DAP through `DAP_JTAG_Sequence`, a J-Link through `HW_JTAG3`) serves every
//! architecture that debugs over JTAG: RISC-V debug transport modules, MIPS EJTAG, MSP430,
//! Arm JTAG-DPs and boundary scan.
//!
//! - [`TapState`] is the 16-state TAP controller, with the shortest TMS path between any
//!   two states.
//! - [`JtagChain`] tracks the state of the TAPs on a chain and shifts instruction and data
//!   registers, one scan at a time or several in one probe round trip ([`Scan`]).
//! - [`JtagChain::scan_chain`] finds the devices on a chain: their IDCODEs (or that they
//!   have none), the total instruction-register length and, where it can tell, each
//!   device's own.
//! - [`ChainPosition`] addresses one device on a chain, with every other device in
//!   BYPASS.
//!
//! Bit strings are packed least significant bit of byte 0 first, the order JTAG shifts
//! them: the first bit shifted in, or out, is bit 0.
//!
//! Devices on a chain are numbered from the probe's TDO pin: device 0 is the one whose
//! TDO drives the probe, so its bits come out of every scan first. A scan's bits reach
//! the devices in the same order: the first bits shifted in end up in device 0.

use std::fmt;

use crate::{Error, Probe, Result};

/// A run of TCK cycles for [`Probe::jtag_sequence`]: TMS held at one level for the whole
/// run, TDI driven from a bit string, and TDO captured if asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JtagRun {
    /// Number of TCK cycles.
    pub cycles: usize,
    /// The level of TMS in every cycle.
    pub tms: bool,
    /// The level of TDI in each cycle, packed least significant bit first. Cycles past the
    /// end of the vector drive TDI low.
    pub tdi: Vec<u8>,
    /// Whether the probe returns TDO as sampled in each cycle.
    pub capture: bool,
}

impl JtagRun {
    /// `cycles` cycles with TMS at `tms`, TDI low and TDO not captured: a move through the
    /// TAP state machine.
    pub fn tms(cycles: usize, tms: bool) -> Self {
        Self {
            cycles,
            tms,
            tdi: Vec::new(),
            capture: false,
        }
    }

    /// `cycles` cycles with TMS at `tms`, shifting `tdi` in and, if `capture` is set, TDO
    /// out.
    pub fn shift(cycles: usize, tms: bool, tdi: Vec<u8>, capture: bool) -> Self {
        Self {
            cycles,
            tms,
            tdi,
            capture,
        }
    }

    /// The level of TDI in cycle `i` of the run.
    pub fn tdi_bit(&self, i: usize) -> bool {
        bit(&self.tdi, i)
    }
}

/// Bit `i` of a packed bit string, least significant bit of byte 0 first; bits past the
/// end read as 0.
pub fn bit(bytes: &[u8], i: usize) -> bool {
    bytes.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 != 0)
}

/// Sets bit `i` of a packed bit string, which must be long enough to hold it.
pub fn set_bit(bytes: &mut [u8], i: usize, value: bool) {
    if value {
        bytes[i / 8] |= 1 << (i % 8);
    } else {
        bytes[i / 8] &= !(1 << (i % 8));
    }
}

/// Bits `start..start + len` of a packed bit string, as a new string starting at bit 0.
pub fn bit_slice(bytes: &[u8], start: usize, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len.div_ceil(8)];
    for i in 0..len {
        set_bit(&mut out, i, bit(bytes, start + i));
    }
    out
}

/// The `len` low bits of `value` as a packed bit string.
pub fn bits_of(value: u64, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len.div_ceil(8)];
    for i in 0..len.min(64) {
        set_bit(&mut out, i, value >> i & 1 != 0);
    }
    out
}

/// The first `len` bits (at most 64) of a packed bit string as a number.
pub fn value_of(bytes: &[u8], len: usize) -> u64 {
    (0..len.min(64)).fold(0, |v, i| v | u64::from(bit(bytes, i)) << i)
}

/// A state of the IEEE 1149.1 TAP controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TapState {
    /// Test-Logic-Reset: the instruction register holds IDCODE, or BYPASS on a device
    /// without one.
    TestLogicReset,
    /// Run-Test/Idle.
    RunTestIdle,
    /// Select-DR-Scan.
    SelectDrScan,
    /// Capture-DR.
    CaptureDr,
    /// Shift-DR.
    ShiftDr,
    /// Exit1-DR.
    Exit1Dr,
    /// Pause-DR.
    PauseDr,
    /// Exit2-DR.
    Exit2Dr,
    /// Update-DR.
    UpdateDr,
    /// Select-IR-Scan.
    SelectIrScan,
    /// Capture-IR.
    CaptureIr,
    /// Shift-IR.
    ShiftIr,
    /// Exit1-IR.
    Exit1Ir,
    /// Pause-IR.
    PauseIr,
    /// Exit2-IR.
    Exit2Ir,
    /// Update-IR.
    UpdateIr,
}

impl TapState {
    /// Every state.
    pub const ALL: [TapState; 16] = [
        TapState::TestLogicReset,
        TapState::RunTestIdle,
        TapState::SelectDrScan,
        TapState::CaptureDr,
        TapState::ShiftDr,
        TapState::Exit1Dr,
        TapState::PauseDr,
        TapState::Exit2Dr,
        TapState::UpdateDr,
        TapState::SelectIrScan,
        TapState::CaptureIr,
        TapState::ShiftIr,
        TapState::Exit1Ir,
        TapState::PauseIr,
        TapState::Exit2Ir,
        TapState::UpdateIr,
    ];

    /// The state a rising TCK edge with TMS at `tms` moves to.
    pub fn next(self, tms: bool) -> TapState {
        use TapState::*;
        match (self, tms) {
            (TestLogicReset, true) => TestLogicReset,
            (TestLogicReset, false) => RunTestIdle,
            (RunTestIdle, true) => SelectDrScan,
            (RunTestIdle, false) => RunTestIdle,
            (SelectDrScan, true) => SelectIrScan,
            (SelectDrScan, false) => CaptureDr,
            (CaptureDr, true) => Exit1Dr,
            (CaptureDr, false) => ShiftDr,
            (ShiftDr, true) => Exit1Dr,
            (ShiftDr, false) => ShiftDr,
            (Exit1Dr, true) => UpdateDr,
            (Exit1Dr, false) => PauseDr,
            (PauseDr, true) => Exit2Dr,
            (PauseDr, false) => PauseDr,
            (Exit2Dr, true) => UpdateDr,
            (Exit2Dr, false) => ShiftDr,
            (UpdateDr, true) => SelectDrScan,
            (UpdateDr, false) => RunTestIdle,
            (SelectIrScan, true) => TestLogicReset,
            (SelectIrScan, false) => CaptureIr,
            (CaptureIr, true) => Exit1Ir,
            (CaptureIr, false) => ShiftIr,
            (ShiftIr, true) => Exit1Ir,
            (ShiftIr, false) => ShiftIr,
            (Exit1Ir, true) => UpdateIr,
            (Exit1Ir, false) => PauseIr,
            (PauseIr, true) => Exit2Ir,
            (PauseIr, false) => PauseIr,
            (Exit2Ir, true) => UpdateIr,
            (Exit2Ir, false) => ShiftIr,
            (UpdateIr, true) => SelectDrScan,
            (UpdateIr, false) => RunTestIdle,
        }
    }

    /// The shortest TMS sequence from this state to `to`; empty when they are the same.
    ///
    /// Reaching Test-Logic-Reset from a state that is not known for certain takes five
    /// cycles with TMS high instead: see [`JtagChain::reset`].
    pub fn path_to(self, to: TapState) -> Vec<bool> {
        // Breadth-first search over 16 states: each state's shortest path is found once.
        let index = |s: TapState| TapState::ALL.iter().position(|&x| x == s).unwrap_or(0);
        let mut previous: [Option<(TapState, bool)>; 16] = [None; 16];
        let mut seen = [false; 16];
        let mut queue = std::collections::VecDeque::from([self]);
        seen[index(self)] = true;
        while let Some(state) = queue.pop_front() {
            if state == to {
                break;
            }
            for tms in [false, true] {
                let next = state.next(tms);
                if !seen[index(next)] {
                    seen[index(next)] = true;
                    previous[index(next)] = Some((state, tms));
                    queue.push_back(next);
                }
            }
        }
        let mut path = Vec::new();
        let mut at = to;
        while at != self {
            let Some((from, tms)) = previous[index(at)] else {
                break;
            };
            path.push(tms);
            at = from;
        }
        path.reverse();
        path
    }
}

/// Splits a TMS sequence into runs of equal TMS, with TDI low and nothing captured.
fn tms_runs(path: &[bool]) -> Vec<JtagRun> {
    let mut runs: Vec<JtagRun> = Vec::new();
    for &tms in path {
        match runs.last_mut() {
            Some(run) if run.tms == tms => run.cycles += 1,
            _ => runs.push(JtagRun::tms(1, tms)),
        }
    }
    runs
}

/// The TMS runs that take a chain from `state` to `to`, resetting it on the way if its
/// state is unknown.
fn path_runs(state: Option<TapState>, to: TapState) -> Vec<JtagRun> {
    let (mut path, from) = match state {
        Some(state) => (Vec::new(), state),
        None => (vec![true; 5], TapState::TestLogicReset),
    };
    path.extend(from.path_to(to));
    tms_runs(&path)
}

/// Which register a [`Scan`] shifts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Register {
    /// The instruction registers, through Shift-IR.
    Instruction,
    /// The data registers the instructions select, through Shift-DR.
    Data,
}

/// One shift through a chain's instruction or data registers, for
/// [`JtagChain::scans`]: from Run-Test/Idle through Capture, `len` cycles of Shift and
/// Update back to Run-Test/Idle, then `idle` more cycles there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scan {
    /// The register shifted.
    pub register: Register,
    /// The bits shifted in, packed least significant bit first.
    pub bits: Vec<u8>,
    /// Number of bits shifted, at least 1.
    pub len: usize,
    /// Cycles to spend in Run-Test/Idle after the scan, for targets that need time to act
    /// on an update.
    pub idle: usize,
}

impl Scan {
    /// A shift of `len` bits through the instruction registers.
    pub fn ir(bits: Vec<u8>, len: usize) -> Self {
        Self {
            register: Register::Instruction,
            bits,
            len,
            idle: 0,
        }
    }

    /// A shift of `len` bits through the data registers.
    pub fn dr(bits: Vec<u8>, len: usize) -> Self {
        Self {
            register: Register::Data,
            bits,
            len,
            idle: 0,
        }
    }

    /// The same scan followed by `cycles` cycles in Run-Test/Idle.
    pub fn then_idle(mut self, cycles: usize) -> Self {
        self.idle = cycles;
        self
    }
}

/// A JTAG scan chain behind a probe, with the state its TAPs are in.
///
/// Every scan starts and ends in Run-Test/Idle. The state is unknown until the first
/// [`reset`](Self::reset), and again after a probe error; a scan from an unknown state
/// resets the chain first.
#[derive(Debug)]
pub struct JtagChain<P> {
    probe: P,
    state: Option<TapState>,
}

/// Most devices [`JtagChain::scan_chain`] looks for.
pub const MAX_DEVICES: usize = 32;

/// Longest total instruction register [`JtagChain::scan_chain`] measures, in bits.
pub const MAX_IR_TOTAL: usize = 512;

impl<P: Probe> JtagChain<P> {
    /// A chain behind `probe`, which must already be connected with JTAG.
    pub fn new(probe: P) -> Self {
        Self { probe, state: None }
    }

    /// The probe.
    pub fn probe(&mut self) -> &mut P {
        &mut self.probe
    }

    /// Gives back the probe.
    pub fn into_inner(self) -> P {
        self.probe
    }

    /// The state the TAPs are in, if known.
    pub fn state(&self) -> Option<TapState> {
        self.state
    }

    /// Runs `runs` on the probe and records the state they end in; after an error the
    /// state is unknown.
    fn run(&mut self, runs: &[JtagRun], end: TapState) -> Result<Vec<Vec<u8>>> {
        match self.probe.jtag_sequence(runs) {
            Ok(tdo) => {
                self.state = Some(end);
                Ok(tdo)
            }
            Err(e) => {
                self.state = None;
                Err(e)
            }
        }
    }

    /// Puts every TAP in Test-Logic-Reset with five TCK cycles of TMS high, whatever state
    /// it was in, and then moves to Run-Test/Idle. Each device's instruction register then
    /// holds IDCODE, or BYPASS if it has no IDCODE register.
    pub fn reset(&mut self) -> Result<()> {
        self.run(
            &[JtagRun::tms(5, true), JtagRun::tms(1, false)],
            TapState::RunTestIdle,
        )?;
        Ok(())
    }

    /// Spends `cycles` TCK cycles in Run-Test/Idle.
    pub fn idle(&mut self, cycles: usize) -> Result<()> {
        let mut runs = path_runs(self.state, TapState::RunTestIdle);
        if cycles > 0 {
            runs.push(JtagRun::tms(cycles, false));
        }
        self.run(&runs, TapState::RunTestIdle)?;
        Ok(())
    }

    /// Shifts `len` bits through the instruction registers of the whole chain and returns
    /// the bits that came out: the values Capture-IR loaded.
    pub fn shift_ir(&mut self, bits: &[u8], len: usize) -> Result<Vec<u8>> {
        let mut out = self.scans(&[Scan::ir(bits.to_vec(), len)])?;
        Ok(out.pop().unwrap_or_default())
    }

    /// Shifts `len` bits through the data registers of the whole chain and returns the bits
    /// that came out: the values Capture-DR loaded.
    pub fn shift_dr(&mut self, bits: &[u8], len: usize) -> Result<Vec<u8>> {
        let mut out = self.scans(&[Scan::dr(bits.to_vec(), len)])?;
        Ok(out.pop().unwrap_or_default())
    }

    /// Runs several scans in one probe round trip and returns the bits each shifted out.
    pub fn scans(&mut self, scans: &[Scan]) -> Result<Vec<Vec<u8>>> {
        let mut runs = Vec::new();
        // For each scan, the index of its first captured run; its second follows.
        let mut captured = Vec::with_capacity(scans.len());
        let mut state = self.state;
        for scan in scans {
            if scan.len == 0 {
                return Err(Error::InvalidArgument("a JTAG scan of no bits"));
            }
            let shift_state = match scan.register {
                Register::Instruction => TapState::ShiftIr,
                Register::Data => TapState::ShiftDr,
            };
            runs.extend(path_runs(state, shift_state));
            // All bits but the last stay in Shift; the last one leaves it for Exit1, and
            // the TAP shifts on that edge too.
            captured.push(runs.len());
            runs.push(JtagRun::shift(
                scan.len - 1,
                false,
                bit_slice(&scan.bits, 0, scan.len - 1),
                true,
            ));
            runs.push(JtagRun::shift(
                1,
                true,
                bit_slice(&scan.bits, scan.len - 1, 1),
                true,
            ));
            // Exit1, then Update, then Run-Test/Idle.
            runs.push(JtagRun::tms(1, true));
            runs.push(JtagRun::tms(1 + scan.idle, false));
            state = Some(TapState::RunTestIdle);
        }
        // A scan of one bit has an empty first run: drop the empty runs, keeping track of
        // where the captures went.
        let tdo = {
            let kept: Vec<usize> = (0..runs.len()).filter(|&i| runs[i].cycles > 0).collect();
            let sent: Vec<JtagRun> = kept.iter().map(|&i| runs[i].clone()).collect();
            let answers = self.run(&sent, TapState::RunTestIdle)?;
            let mut tdo = vec![Vec::new(); runs.len()];
            for (answer, &i) in answers.into_iter().zip(&kept) {
                tdo[i] = answer;
            }
            tdo
        };
        Ok(scans
            .iter()
            .zip(captured)
            .map(|(scan, first)| {
                let mut out = vec![0u8; scan.len.div_ceil(8)];
                for i in 0..scan.len - 1 {
                    set_bit(&mut out, i, bit(&tdo[first], i));
                }
                set_bit(&mut out, scan.len - 1, bit(&tdo[first + 1], 0));
                out
            })
            .collect())
    }

    /// Finds the devices on the chain.
    ///
    /// Resets the chain and reads the data registers reset selects: a device with an
    /// IDCODE register shifts out its 32-bit IDCODE (bit 0 set), a device without one its
    /// 1-bit BYPASS register (a 0). Then it measures the total instruction-register length
    /// by passing a single 0 through instruction registers filled with ones, and splits it
    /// between the devices where it can (see [`ChainScan`]). The instruction registers are
    /// left holding all ones, BYPASS on every device, and the chain is reset again at the
    /// end, so no device is ever given another instruction.
    pub fn scan_chain(&mut self) -> Result<ChainScan> {
        self.reset()?;
        // Ones shifted in behind the devices come back out as an all-ones "IDCODE", which
        // no device has: that marks the end of the chain.
        let dr_len = 32 * MAX_DEVICES + 32;
        let ones = vec![0xFFu8; dr_len.div_ceil(8)];
        let dr = self.shift_dr(&ones, dr_len)?;
        let mut idcodes = Vec::new();
        let mut at = 0;
        let mut ended = false;
        while at < dr_len {
            if !bit(&dr, at) {
                idcodes.push(None);
                at += 1;
            } else if at + 32 > dr_len {
                break;
            } else {
                let value = value_of(&bit_slice(&dr, at, 32), 32) as u32;
                if value == u32::MAX {
                    ended = true;
                    break;
                }
                idcodes.push(Some(IdCode(value)));
                at += 32;
            }
            if idcodes.len() > MAX_DEVICES {
                break;
            }
        }
        if !ended {
            return Err(if idcodes.iter().all(Option::is_none) {
                Error::NoTarget("TDO stayed low through the whole chain scan")
            } else {
                Error::Target(format!(
                    "the JTAG chain holds more than {MAX_DEVICES} devices, or its TDO is stuck"
                ))
            });
        }
        if idcodes.is_empty() {
            return Err(Error::NoTarget(
                "TDO stayed high: no device is on the JTAG chain, or TDO is not connected",
            ));
        }

        // Fill the instruction registers with ones, shift a single 0 through them and
        // count the cycles until it comes out; more ones behind it leave every device in
        // BYPASS when the scan updates.
        let len = 2 * MAX_IR_TOTAL + 1;
        let mut bits = vec![0xFFu8; len.div_ceil(8)];
        set_bit(&mut bits, MAX_IR_TOTAL, false);
        let ir = self.shift_ir(&bits, len)?;
        let ir_total = (MAX_IR_TOTAL..len)
            .find(|&i| !bit(&ir, i))
            .map(|i| i - MAX_IR_TOTAL)
            .ok_or_else(|| {
                Error::Target(format!(
                    "the instruction registers on the JTAG chain are longer than {MAX_IR_TOTAL} bits, or TDO is stuck high"
                ))
            })?;
        if ir_total < idcodes.len() * 2 {
            return Err(Error::Target(format!(
                "the JTAG chain's instruction registers total {ir_total} bits, too few for {} devices",
                idcodes.len()
            )));
        }
        let ir_capture = bit_slice(&ir, 0, ir_total);
        let ir_lens = split_ir(&idcodes, &ir_capture, ir_total);
        self.reset()?;
        Ok(ChainScan {
            devices: idcodes
                .into_iter()
                .zip(ir_lens)
                .map(|(idcode, ir_len)| ChainDevice { idcode, ir_len })
                .collect(),
            ir_total,
            ir_capture,
        })
    }

    /// Loads `instruction` into the device at `position` and BYPASS into every other device,
    /// and returns the value the device's Capture-IR loaded.
    pub fn select(&mut self, position: &ChainPosition, instruction: u64) -> Result<u64> {
        let out = self.scans(&[position.ir_scan(instruction)])?;
        Ok(value_of(
            &bit_slice(&out[0], position.ir_before, position.ir_len),
            position.ir_len,
        ))
    }

    /// Shifts `len` bits through the data register selected in the device at `position`,
    /// with every other device in BYPASS, and returns the bits it shifted out.
    pub fn shift_device_dr(
        &mut self,
        position: &ChainPosition,
        bits: &[u8],
        len: usize,
    ) -> Result<Vec<u8>> {
        let out = self.scans(&[position.dr_scan(bits, len)])?;
        Ok(position.dr_out(&out[0], len))
    }
}

/// Splits the chain's total instruction-register length between its devices.
///
/// IEEE 1149.1 makes every device's Capture-IR value end in binary 01, so in the captured
/// bits (device 0's first, least significant bit first) each device starts with a 1
/// followed by a 0. When exactly one such start falls where each device begins, and
/// there are as many as devices, the split is certain enough to use. Otherwise lengths
/// known from IDCODEs fill in, and a single device left over takes what remains.
fn split_ir(idcodes: &[Option<IdCode>], capture: &[u8], total: usize) -> Vec<Option<usize>> {
    let starts: Vec<usize> = (0..total.saturating_sub(1))
        .filter(|&i| bit(capture, i) && !bit(capture, i + 1))
        .collect();
    if starts.len() == idcodes.len() && starts.first() == Some(&0) {
        let mut lens: Vec<Option<usize>> = starts.windows(2).map(|w| Some(w[1] - w[0])).collect();
        lens.push(Some(total - starts.last().copied().unwrap_or(0)));
        // A length a known IDCODE contradicts means the capture bits misled the split.
        let consistent = idcodes.iter().zip(&lens).all(|(id, len)| {
            id.and_then(IdCode::known_ir_len)
                .is_none_or(|known| Some(known) == *len)
        });
        if consistent {
            return lens;
        }
    }
    let mut lens: Vec<Option<usize>> = idcodes
        .iter()
        .map(|id| id.and_then(IdCode::known_ir_len))
        .collect();
    let known: usize = lens.iter().flatten().sum();
    let unknown: Vec<usize> = (0..lens.len()).filter(|&i| lens[i].is_none()).collect();
    match unknown.as_slice() {
        [] if known != total => vec![None; idcodes.len()],
        [one] if known + 2 <= total => {
            lens[*one] = Some(total - known);
            lens
        }
        _ => lens,
    }
}

/// What [`JtagChain::scan_chain`] found on a chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainScan {
    /// The devices, starting with the one nearest the probe's TDO pin.
    pub devices: Vec<ChainDevice>,
    /// Total length of the instruction registers on the chain, in bits.
    pub ir_total: usize,
    /// The bits the instruction registers captured, device 0's first: each device's ends
    /// (in its first two bits) in binary 01.
    pub ir_capture: Vec<u8>,
}

impl ChainScan {
    /// Where device `index` sits on the chain, for scans that reach it alone; fails if the
    /// instruction-register length of any device is unknown.
    pub fn position(&self, index: usize) -> Result<ChainPosition> {
        let lens: Option<Vec<usize>> = self.devices.iter().map(|d| d.ir_len).collect();
        let lens = lens.ok_or(Error::InvalidArgument(
            "the instruction-register length of a device on the chain is unknown",
        ))?;
        ChainPosition::new(&lens, index)
    }
}

/// One device on a JTAG chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChainDevice {
    /// Its IDCODE, or `None` for a device without an IDCODE register.
    pub idcode: Option<IdCode>,
    /// Length of its instruction register in bits, when the scan could tell.
    pub ir_len: Option<usize>,
}

/// Where one device sits on a chain: its instruction-register length and how many
/// instruction and BYPASS bits the other devices add on each side of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChainPosition {
    /// The device's instruction-register length.
    pub ir_len: usize,
    /// Instruction bits of the devices between it and the probe's TDO.
    pub ir_before: usize,
    /// Instruction bits of the devices between it and the probe's TDI.
    pub ir_after: usize,
    /// Devices between it and the probe's TDO: one BYPASS bit each.
    pub dr_before: usize,
    /// Devices between it and the probe's TDI: one BYPASS bit each.
    pub dr_after: usize,
}

impl ChainPosition {
    /// The only device on a chain.
    pub fn single(ir_len: usize) -> Self {
        Self {
            ir_len,
            ir_before: 0,
            ir_after: 0,
            dr_before: 0,
            dr_after: 0,
        }
    }

    /// Device `index` on a chain whose devices have the instruction-register lengths
    /// `ir_lens`, device 0 nearest the probe's TDO.
    pub fn new(ir_lens: &[usize], index: usize) -> Result<Self> {
        let ir_len = *ir_lens.get(index).ok_or(Error::InvalidArgument(
            "no device at that position on the chain",
        ))?;
        if !(2..=64).contains(&ir_len) {
            return Err(Error::InvalidArgument(
                "instruction registers are 2 to 64 bits long",
            ));
        }
        Ok(Self {
            ir_len,
            ir_before: ir_lens[..index].iter().sum(),
            ir_after: ir_lens[index + 1..].iter().sum(),
            dr_before: index,
            dr_after: ir_lens.len() - index - 1,
        })
    }

    /// The instruction scan that loads `instruction` into this device and BYPASS (all
    /// ones) into the others.
    pub fn ir_scan(&self, instruction: u64) -> Scan {
        let len = self.ir_before + self.ir_len + self.ir_after;
        let mut bits = vec![0xFFu8; len.div_ceil(8)];
        for i in 0..self.ir_len {
            set_bit(&mut bits, self.ir_before + i, instruction >> i & 1 != 0);
        }
        Scan::ir(bits, len)
    }

    /// The data scan that shifts `len` bits of `bits` through this device, with the other
    /// devices' BYPASS bits around them.
    pub fn dr_scan(&self, bits: &[u8], len: usize) -> Scan {
        let total = self.dr_before + len + self.dr_after;
        let mut out = vec![0u8; total.div_ceil(8)];
        for i in 0..len {
            set_bit(&mut out, self.dr_before + i, bit(bits, i));
        }
        Scan::dr(out, total)
    }

    /// The bits this device shifted out of a [`dr_scan`](Self::dr_scan) of `len` bits.
    pub fn dr_out(&self, scanned: &[u8], len: usize) -> Vec<u8> {
        bit_slice(scanned, self.dr_before, len)
    }
}

/// A 32-bit JTAG IDCODE: version, part number and the manufacturer's JEDEC JEP106 code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IdCode(pub u32);

impl IdCode {
    /// Bits 31:28, the version.
    pub fn version(self) -> u8 {
        (self.0 >> 28) as u8
    }

    /// Bits 27:12, the part number.
    pub fn part(self) -> u16 {
        (self.0 >> 12) as u16
    }

    /// Bits 11:1, the manufacturer: the JEP106 bank (the number of continuation codes) in
    /// bits 10:7 and the identity code, without its parity bit, in bits 6:0.
    pub fn manufacturer(self) -> u16 {
        ((self.0 >> 1) & 0x7FF) as u16
    }

    /// The manufacturer's name, for the manufacturers whose parts this project meets most.
    pub fn manufacturer_name(self) -> Option<&'static str> {
        Some(match self.manufacturer() {
            0x015 => "NXP",
            0x017 => "Texas Instruments",
            0x020 => "STMicroelectronics",
            0x029 => "Microchip",
            0x049 => "Xilinx",
            0x06E => "Intel (Altera)",
            0x23B => "Arm",
            0x244 => "Nordic Semiconductor",
            0x489 => "SiFive",
            0x612 => "Espressif",
            _ => return None,
        })
    }

    /// The instruction-register length of devices whose IDCODE says what they are: an Arm
    /// JTAG-DP has 4 bits, and the boundary-scan TAP STMicroelectronics chains ahead of it
    /// on STM32 parts has 5.
    pub fn known_ir_len(self) -> Option<usize> {
        match self.manufacturer() {
            0x23B => Some(4),
            0x020 => Some(5),
            _ => None,
        }
    }
}

impl fmt::Display for IdCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#010x}", self.0)
    }
}

#[cfg(test)]
mod tests;
