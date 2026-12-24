//! A target's SW-DP at the wire level, in front of any [`Probe`] (usually a
//! [`SimTarget`](crate::sim::SimTarget)), so that hosts that clock SWD cycle by cycle, such
//! as [`JLink`](crate::jlink::JLink), can be tested without hardware.
//!
//! [`SwdWire`] follows the host's cycles the way an ADIv5 SW-DP does, and runs each
//! transfer it decodes as one operation on the probe behind it:
//!
//! - 50 or more cycles with SWDIO high are a line reset. After one, the debug port takes
//!   only a `DPIDR` read, or on a multi-drop bus a `TARGETSEL` write and then a `DPIDR`
//!   read; anything else gets no answer.
//! - A request with a bad parity, stop or park bit gets no answer, and so does a request
//!   the probe behind does not answer (a deselected multi-drop port). The debug port then
//!   ignores everything until the next line reset.
//! - Access-port reads are posted: the data of each is the result of the access port's
//!   previous read, and `RDBUFF` returns the last.
//! - An access-port transfer the probe behind faults is acknowledged OK, and the failure
//!   shows as FAULT on the next transfer, as on hardware, where the access port finishes
//!   after the acknowledge.
//! - While a sticky flag is set, every transfer but a `DPIDR` or `CTRL/STAT` read and an
//!   `ABORT` write gets FAULT.
//! - WAIT answers can be asked for ([`inject_waits`](SwdWire::inject_waits),
//!   [`wait_every`](SwdWire::wait_every)); they go to access-port transfers and `RDBUFF`
//!   reads. With `CTRL/STAT.ORUNDETECT` set, a WAIT or FAULT keeps the data phase and sets
//!   `STICKYORUN`; without it, the transfer ends after the acknowledge and a turnaround.
//! - Write data with a parity error is dropped and sets `WDATAERR`.
//! - SWDIO is pulled high when nobody drives it. A cycle in which the host and the target
//!   both drive it is counted in [`contention`](SwdWire::contention): a host bug.

use dseg_proto::{Ack, Port, TransferOp, Wire};

use super::Cycles;
use crate::{Error, Probe};

/// Cycles with SWDIO high that make a line reset.
const LINE_RESET_CYCLES: u32 = 50;

const CTRL_ORUNDETECT: u32 = 1 << 0;
const CTRL_STICKYORUN: u32 = 1 << 1;
const CTRL_WDATAERR: u32 = 1 << 7;
const ABORT_STKERRCLR: u32 = 1 << 2;
const ABORT_WDERRCLR: u32 = 1 << 3;
const ABORT_ORUNERRCLR: u32 = 1 << 4;

/// A decoded request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Request {
    port: Port,
    read: bool,
    address: u8,
}

/// Where the debug port is in the protocol.
#[derive(Clone, Copy, Debug)]
enum State {
    /// Waiting for a start bit.
    Idle,
    /// Ignoring everything until a line reset.
    Lockout,
    /// SWDIO has been high long enough for a line reset; waiting for it to go low.
    LineReset,
    /// Collecting request bits; bit 0, the start bit, has been seen.
    Request { bits: u8, count: u8 },
    /// The turnaround before the acknowledge.
    TurnToTarget {
        req: Request,
        ack: Option<u8>,
        data: u32,
    },
    /// The three acknowledge bits, driven unless `ack` is `None`.
    Ack {
        req: Request,
        ack: Option<u8>,
        data: u32,
        index: u8,
    },
    /// Read data and its parity, driven when `drive`.
    ReadData { value: u64, drive: bool, index: u8 },
    /// The turnaround back to the host.
    TurnToHost,
    /// The turnaround before write data.
    TurnBeforeWrite { req: Request, ok: bool },
    /// Write data and its parity, taken when `ok`.
    WriteData {
        req: Request,
        ok: bool,
        value: u64,
        index: u8,
    },
    /// The five cycles of a `TARGETSEL` write that no target drives.
    TargetselGap { index: u8 },
    /// `TARGETSEL` data and parity.
    TargetselData { value: u64, index: u8 },
}

/// When in each cycle a probe samples SWDIO.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sampling {
    /// Just before the rising edge, while SWCLK is low.
    BeforeRisingEdge,
    /// Just after the rising edge, once the target has moved on to its next bit.
    AfterRisingEdge,
}

/// A wire-level SW-DP in front of a [`Probe`]. See the [module docs](self).
#[derive(Debug)]
pub struct SwdWire<P> {
    probe: P,
    probe_connected: bool,
    state: State,
    highs: u32,
    /// After a line reset, until a `DPIDR` read.
    after_reset: bool,
    select: u32,
    orundetect: bool,
    sticky_err: bool,
    sticky_orun: bool,
    wdata_err: bool,
    /// Result of the last access-port read, which `RDBUFF` and the next access-port read
    /// return.
    posted: u32,
    waits_pending: u32,
    wait_period: Option<u32>,
    wait_counter: u32,
    /// Cycles clocked so far.
    now: u64,
    /// How long each access-port access keeps the access port busy, in cycles.
    ap_busy: u64,
    /// The cycle from which the access port takes a new access.
    ap_free_at: u64,
    /// Cycles in which the host and the target drove SWDIO at once.
    pub contention: usize,
    /// Line resets seen.
    pub line_resets: usize,
    /// Requests that broke the protocol (bad parity, stop or park bit).
    pub protocol_errors: usize,
    /// Transfers acknowledged OK.
    pub transfers: usize,
    /// WAIT answers given.
    pub waits: usize,
    /// `TARGETSEL` writes seen.
    pub targetsels: usize,
}

impl<P: Probe> SwdWire<P> {
    /// A debug port in front of `probe`, as at power-on: it expects a line reset.
    pub fn new(probe: P) -> Self {
        Self {
            probe,
            probe_connected: false,
            state: State::Lockout,
            highs: 0,
            after_reset: true,
            select: 0,
            orundetect: false,
            sticky_err: false,
            sticky_orun: false,
            wdata_err: false,
            posted: 0,
            waits_pending: 0,
            wait_period: None,
            wait_counter: 0,
            now: 0,
            ap_busy: 0,
            ap_free_at: 0,
            contention: 0,
            line_resets: 0,
            protocol_errors: 0,
            transfers: 0,
            waits: 0,
            targetsels: 0,
        }
    }

    /// The probe behind the debug port.
    pub fn probe(&mut self) -> &mut P {
        &mut self.probe
    }

    /// Answers WAIT to the next `count` access-port transfers and `RDBUFF` reads.
    pub fn inject_waits(&mut self, count: u32) {
        self.waits_pending += count;
    }

    /// Answers WAIT to one in every `period` access-port transfers and `RDBUFF` reads
    /// (the transfer sent again after it then goes through), or never with `None`.
    pub fn wait_every(&mut self, period: Option<u32>) {
        self.wait_period = period.filter(|&p| p > 0);
        self.wait_counter = 0;
    }

    /// Makes every access-port access keep the access port busy for `cycles` clock
    /// cycles, counted from the end of its request for a read and from the end of its data
    /// for a write, the way a slow bus behind a MEM-AP does. An access-port transfer or
    /// `RDBUFF` read that arrives while it is busy is answered WAIT. 0 (the default) makes
    /// the access port take every access at once.
    pub fn slow_access_port(&mut self, cycles: u64) {
        self.ap_busy = cycles;
    }

    /// Stops the WAIT answers asked for with [`inject_waits`](Self::inject_waits) and
    /// [`wait_every`](Self::wait_every).
    pub fn cancel_waits(&mut self) {
        self.waits_pending = 0;
        self.wait_period = None;
    }

    /// Whether `CTRL/STAT.ORUNDETECT` is set.
    pub fn overrun_detect(&self) -> bool {
        self.orundetect
    }

    /// Clocks `cycles` and returns SWDIO as sampled in each, packed least significant bit
    /// first. Each cycle is sampled just before its rising edge, as CMSIS-DAP's reference
    /// firmware samples: the acknowledge of a transfer shows up in the three cycles after
    /// the turnaround that follows the request.
    pub fn clock(&mut self, cycles: &Cycles) -> Vec<u8> {
        self.clock_sampled(cycles, Sampling::BeforeRisingEdge)
    }

    /// Clocks `cycles` and returns SWDIO as a probe that samples just after each rising
    /// edge sees it, packed least significant bit first. A J-Link reports `HW_JTAG3`
    /// samples this way: a bit the target drives shows up one cycle earlier than in
    /// [`clock`](Self::clock), so the acknowledge starts in the turnaround cycle, and the
    /// last cycle of a run already shows the bit the target drives in the cycle after it.
    pub fn clock_after_rising_edge(&mut self, cycles: &Cycles) -> Vec<u8> {
        self.clock_sampled(cycles, Sampling::AfterRisingEdge)
    }

    fn clock_sampled(&mut self, cycles: &Cycles, sampling: Sampling) -> Vec<u8> {
        self.connect_probe();
        let mut sampled = vec![0u8; cycles.len().div_ceil(8)];
        for i in 0..cycles.len() {
            let host = cycles.get(i);
            let before = self.cycle(host);
            let level = match sampling {
                Sampling::BeforeRisingEdge => before,
                // After the rising edge the target already drives its next bit; a host
                // that drives keeps its level until the next cycle, and a released line
                // is pulled up.
                Sampling::AfterRisingEdge => self.driving().or(host).unwrap_or(true),
            };
            if level {
                sampled[i / 8] |= 1 << (i % 8);
            }
        }
        sampled
    }

    /// Clocks one cycle with the host driving `host` (or releasing SWDIO for `None`) and
    /// returns the line's level before the rising edge. For hosts that are simulated down to
    /// their pins, which see the line between the edges with [`driving`](Self::driving).
    pub fn clock_cycle(&mut self, host: Option<bool>) -> bool {
        self.connect_probe();
        self.cycle(host)
    }

    fn connect_probe(&mut self) {
        if !self.probe_connected {
            self.probe_connected = self.probe.connect(Wire::Swd).is_ok();
        }
    }

    /// One clock cycle with the host driving `host` (or releasing SWDIO for `None`).
    /// Returns the line's level.
    fn cycle(&mut self, host: Option<bool>) -> bool {
        self.now += 1;
        let target = self.driving();
        if target.is_some() && host.is_some() {
            self.contention += 1;
        }
        let line = target.or(host).unwrap_or(true);
        if line {
            self.highs = self.highs.saturating_add(1);
            if self.highs >= LINE_RESET_CYCLES {
                self.state = State::LineReset;
                return line;
            }
        } else {
            let reset = self.highs >= LINE_RESET_CYCLES;
            self.highs = 0;
            if reset {
                self.line_reset();
                return line;
            }
        }
        self.advance(line);
        line
    }

    /// The level the target drives in the current cycle, if it drives.
    pub fn driving(&self) -> Option<bool> {
        match self.state {
            State::Ack {
                ack: Some(ack),
                index,
                ..
            } => Some((ack >> index) & 1 == 1),
            State::ReadData {
                value,
                drive: true,
                index,
            } => Some((value >> index) & 1 == 1),
            _ => None,
        }
    }

    fn line_reset(&mut self) {
        self.line_resets += 1;
        self.state = State::Idle;
        self.after_reset = true;
        // Tell the probe behind, which deselects a multi-drop port.
        let _ = self.probe.swj_sequence(51, &[0xFF; 7]);
    }

    fn advance(&mut self, line: bool) {
        self.state = match self.state {
            State::Idle if line => State::Request { bits: 1, count: 1 },
            State::Idle => State::Idle,
            State::Lockout => State::Lockout,
            State::LineReset => State::LineReset,
            State::Request { bits, count } => {
                let bits = bits | (u8::from(line) << count);
                if count + 1 < 8 {
                    State::Request {
                        bits,
                        count: count + 1,
                    }
                } else {
                    self.request(bits)
                }
            }
            State::TurnToTarget { req, ack, data } => State::Ack {
                req,
                ack,
                data,
                index: 0,
            },
            State::Ack {
                req,
                ack,
                data,
                index,
            } => {
                if index < 2 {
                    State::Ack {
                        req,
                        ack,
                        data,
                        index: index + 1,
                    }
                } else {
                    self.after_ack(req, ack, data)
                }
            }
            State::ReadData {
                value,
                drive,
                index,
            } => {
                if index < 32 {
                    State::ReadData {
                        value,
                        drive,
                        index: index + 1,
                    }
                } else {
                    State::TurnToHost
                }
            }
            State::TurnToHost => State::Idle,
            State::TurnBeforeWrite { req, ok } => State::WriteData {
                req,
                ok,
                value: 0,
                index: 0,
            },
            State::WriteData {
                req,
                ok,
                value,
                index,
            } => {
                let value = value | (u64::from(line) << index);
                if index < 32 {
                    State::WriteData {
                        req,
                        ok,
                        value,
                        index: index + 1,
                    }
                } else {
                    if ok {
                        self.write(req, value);
                    }
                    State::Idle
                }
            }
            State::TargetselGap { index } => {
                if index < 4 {
                    State::TargetselGap { index: index + 1 }
                } else {
                    State::TargetselData { value: 0, index: 0 }
                }
            }
            State::TargetselData { value, index } => {
                let value = value | (u64::from(line) << index);
                if index < 32 {
                    State::TargetselData {
                        value,
                        index: index + 1,
                    }
                } else {
                    let data = value as u32;
                    if (value >> 32) & 1 == u64::from(data.count_ones() % 2) {
                        self.targetsels += 1;
                        let _ = self.probe.write_targetsel(data);
                    }
                    State::Idle
                }
            }
        };
    }

    /// A complete request: decides the answer, running a read at once.
    fn request(&mut self, bits: u8) -> State {
        let b = |i: u8| (bits >> i) & 1 == 1;
        let parity_ok = b(5) == (b(1) ^ b(2) ^ b(3) ^ b(4));
        if !parity_ok || b(6) || !b(7) {
            self.protocol_errors += 1;
            return State::Lockout;
        }
        let req = Request {
            port: if b(1) { Port::Ap } else { Port::Dp },
            read: b(2),
            address: (u8::from(b(3)) << 2) | (u8::from(b(4)) << 3),
        };
        if req.port == Port::Dp && !req.read && req.address == 0xC {
            return State::TargetselGap { index: 0 };
        }
        let (ack, data) = self.answer(req);
        State::TurnToTarget { req, ack, data }
    }

    /// The acknowledge (`None` for no answer) and, for an OK read, the data.
    fn answer(&mut self, req: Request) -> (Option<u8>, u32) {
        const OK: u8 = 0b001;
        const WAIT: u8 = 0b010;
        const FAULT: u8 = 0b100;
        let idr_read = req.port == Port::Dp && req.read && req.address == 0x0;
        if self.after_reset && !idr_read {
            return (None, 0);
        }
        let ctrl_read = req.port == Port::Dp && req.read && req.address == 0x4;
        let abort_write = req.port == Port::Dp && !req.read && req.address == 0x0;
        let exempt = idr_read || (ctrl_read && self.select & 0xF == 0) || abort_write;
        if (self.sticky_err || self.sticky_orun || self.wdata_err) && !exempt {
            if self.orundetect {
                self.sticky_orun = true;
            }
            return (Some(FAULT), 0);
        }
        let waitable =
            req.port == Port::Ap || (req.port == Port::Dp && req.read && req.address == 0xC);
        if waitable && (self.now < self.ap_free_at || self.take_wait()) {
            self.waits += 1;
            if self.orundetect {
                self.sticky_orun = true;
            }
            return (Some(WAIT), 0);
        }
        if !req.read {
            return (Some(OK), 0);
        }
        if req.port == Port::Ap {
            self.ap_free_at = self.now + self.ap_busy;
        }
        let value = match (req.port, req.address) {
            (Port::Dp, 0xC) => self.posted,
            (Port::Dp, address) => match self.run(TransferOp::dp_read(address)) {
                Ok(value) => {
                    if address == 0x0 {
                        self.after_reset = false;
                    }
                    if address == 0x4 && self.select & 0xF == 0 {
                        value
                            | if self.sticky_orun { CTRL_STICKYORUN } else { 0 }
                            | if self.wdata_err { CTRL_WDATAERR } else { 0 }
                    } else {
                        value
                    }
                }
                Err(_) => return (None, 0),
            },
            (Port::Ap, address) => {
                let previous = self.posted;
                match self.run(TransferOp::ap_read(address)) {
                    Ok(value) => self.posted = value,
                    Err(Ack::Fault) => {
                        // The access port fails after acknowledging: the next transfer
                        // sees it.
                        self.sticky_err = true;
                        self.posted = 0;
                    }
                    Err(_) => return (None, 0),
                }
                previous
            }
        };
        (Some(OK), value)
    }

    /// Whether the next waitable transfer gets WAIT.
    fn take_wait(&mut self) -> bool {
        if self.waits_pending > 0 {
            self.waits_pending -= 1;
            return true;
        }
        let Some(period) = self.wait_period else {
            return false;
        };
        self.wait_counter += 1;
        if self.wait_counter >= period {
            self.wait_counter = 0;
            return true;
        }
        false
    }

    fn after_ack(&mut self, req: Request, ack: Option<u8>, data: u32) -> State {
        match ack {
            None => State::Lockout,
            Some(0b001) => {
                self.transfers += 1;
                if req.read {
                    let parity = u64::from(data.count_ones() % 2);
                    State::ReadData {
                        value: u64::from(data) | (parity << 32),
                        drive: true,
                        index: 0,
                    }
                } else {
                    State::TurnBeforeWrite { req, ok: true }
                }
            }
            Some(_) if self.orundetect => {
                if req.read {
                    State::ReadData {
                        value: 0,
                        drive: false,
                        index: 0,
                    }
                } else {
                    State::TurnBeforeWrite { req, ok: false }
                }
            }
            Some(_) => State::TurnToHost,
        }
    }

    /// Carries out a write acknowledged OK, once its data has arrived.
    fn write(&mut self, req: Request, raw: u64) {
        let value = raw as u32;
        if (raw >> 32) & 1 != u64::from(value.count_ones() % 2) {
            self.wdata_err = true;
            return;
        }
        match (req.port, req.address) {
            (Port::Dp, 0x0) => {
                if value & ABORT_STKERRCLR != 0 {
                    self.sticky_err = false;
                }
                if value & ABORT_ORUNERRCLR != 0 {
                    self.sticky_orun = false;
                }
                if value & ABORT_WDERRCLR != 0 {
                    self.wdata_err = false;
                }
                let _ = self.run(TransferOp::dp_write(0x0, value));
            }
            (Port::Dp, address) => {
                if address == 0x8 {
                    self.select = value;
                } else if address == 0x4 && self.select & 0xF == 0 {
                    self.orundetect = value & CTRL_ORUNDETECT != 0;
                }
                let _ = self.run(TransferOp::dp_write(address, value));
            }
            (Port::Ap, address) => {
                self.ap_free_at = self.now + self.ap_busy;
                if let Err(Ack::Fault) = self.run(TransferOp::ap_write(address, value)) {
                    self.sticky_err = true;
                }
            }
        }
    }

    /// Runs one operation on the probe behind: its value, or the acknowledge it failed
    /// with.
    fn run(&mut self, op: TransferOp) -> std::result::Result<u32, Ack> {
        let mut reads = Vec::with_capacity(1);
        match self.probe.transfer(&[op], &mut reads) {
            Ok(()) => Ok(reads.first().copied().unwrap_or(0)),
            Err(Error::Ack { ack, .. }) => Err(ack),
            Err(_) => Err(Ack::NoResponse),
        }
    }
}
