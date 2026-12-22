//! The debug session: which wire is active, and batched DP/AP register transfers on it.
//!
//! Both host interfaces (CMSIS-DAP and the native protocol) run their register transfers
//! through [`Probe::run_batch`], which hides the posted-read pipeline: every read in a batch
//! returns the value of the register it names.
//!
//! Over SWD only access-port reads are posted: the value comes back with the next access, or
//! from a read of the debug port's `RDBUFF`. Over JTAG every read is posted the same way.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::jtag::{self, Jtag};
use crate::swd::{self, Swd};

/// CMSIS-DAP request bit: access port.
pub const REQ_APNDP: u8 = swd::REQ_APNDP;
/// CMSIS-DAP request bit: read.
pub const REQ_RNW: u8 = swd::REQ_RNW;
/// CMSIS-DAP request bit: read until the value matches the match mask and value.
pub const REQ_MATCH_VALUE: u8 = 1 << 4;
/// CMSIS-DAP request bit: write the match mask instead of accessing the target.
pub const REQ_MATCH_MASK: u8 = 1 << 5;
/// CMSIS-DAP request byte for a read of the debug port's `RDBUFF` (address 0xC).
pub const REQ_RDBUFF: u8 = REQ_RNW | 0x0C;

/// Set while VCOM TX may drive `TDI_A`: during an SWD session, when `TGT_OE` is high (so
/// U6 passes TX to the target) and JTAG doesn't own TDI.
pub static VCOM_TX_ALLOWED: AtomicBool = AtomicBool::new(false);

/// Which wire protocol is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// No session: the probe drives nothing on the target.
    Off,
    /// Serial Wire Debug.
    Swd,
    /// JTAG.
    Jtag,
}

/// The outcome of a register access, in CMSIS-DAP's encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Ack {
    /// Completed.
    Ok = 1,
    /// The target asked to retry, and retries ran out.
    Wait = 2,
    /// The target reported a fault.
    Fault = 4,
    /// No valid acknowledge (no target, wrong wire, or a protocol error).
    NoResponse = 7,
    /// Read data failed its parity check.
    ParityError = 8,
    /// A value-match read never matched.
    Mismatch = 16,
}

impl From<swd::Ack> for Ack {
    fn from(ack: swd::Ack) -> Self {
        match ack {
            swd::Ack::Ok => Ack::Ok,
            swd::Ack::Wait => Ack::Wait,
            swd::Ack::Fault => Ack::Fault,
            swd::Ack::NoResponse => Ack::NoResponse,
            swd::Ack::ParityError => Ack::ParityError,
        }
    }
}

/// One operation of a batch.
#[derive(Clone, Copy, Debug)]
pub struct Op {
    /// CMSIS-DAP request byte: bit 0 `APnDP`, bit 1 `RnW`, bits 2-3 `A[3:2]`, bit 4 match
    /// value, bit 5 match mask.
    pub request: u8,
    /// Value to write, or value to match.
    pub data: u32,
}

/// The outcome of a batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchResult {
    /// Operations that completed.
    pub completed: u16,
    /// Acknowledge of the last operation attempted.
    pub ack: Ack,
}

/// Transfer options, set by CMSIS-DAP's `DAP_TransferConfigure`.
#[derive(Clone, Copy, Debug)]
pub struct TransferConfig {
    /// Retries after a WAIT acknowledge.
    pub wait_retry: u16,
    /// Reads of a value-match operation before giving up.
    pub match_retry: u16,
    /// Mask for value-match reads.
    pub match_mask: u32,
}

/// The debug session.
#[derive(Debug)]
pub struct Probe {
    /// The SWD engine.
    pub swd: Swd,
    /// The JTAG engine.
    pub jtag: Jtag,
    /// Transfer options.
    pub config: TransferConfig,
    mode: Mode,
    /// Requested clock, applied to whichever engine is active.
    hz: u32,
}

impl Default for Probe {
    fn default() -> Self {
        Self::new()
    }
}

impl Probe {
    /// No session, 4 MHz requested.
    pub const fn new() -> Self {
        Self {
            swd: Swd::new(),
            jtag: Jtag::new(),
            config: TransferConfig {
                wait_retry: 100,
                match_retry: 0,
                match_mask: 0,
            },
            mode: Mode::Off,
            hz: 4_000_000,
        }
    }

    /// The active wire.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Sets the clock for both engines; returns the one the active engine (SWD if none) uses.
    pub fn set_clock(&mut self, hz: u32) -> u32 {
        self.hz = hz;
        let jtag_hz = self.jtag.set_clock(hz);
        let swd_hz = self.swd.set_clock(hz);
        if self.mode == Mode::Jtag {
            jtag_hz
        } else {
            swd_hz
        }
    }

    /// Starts a session on `mode`, ending any other first.
    pub fn connect(&mut self, mode: Mode) {
        self.disconnect();
        match mode {
            Mode::Off => {}
            Mode::Swd => {
                self.swd.set_clock(self.hz);
                self.swd.enable();
            }
            Mode::Jtag => {
                self.jtag.set_clock(self.hz);
                self.jtag.enable();
            }
        }
        self.mode = mode;
        VCOM_TX_ALLOWED.store(mode == Mode::Swd, Ordering::Relaxed);
    }

    /// Ends the session and stops driving the target.
    pub fn disconnect(&mut self) {
        match self.mode {
            Mode::Off => {}
            Mode::Swd => self.swd.disable(),
            Mode::Jtag => self.jtag.disable(),
        }
        self.mode = Mode::Off;
        VCOM_TX_ALLOWED.store(false, Ordering::Relaxed);
    }

    /// Selects the scan chain device that batches go to; returns whether there is one with
    /// that index. SWD has no chain, and CMSIS-DAP ignores the index there.
    pub fn select_device(&mut self, index: u8) -> bool {
        self.mode != Mode::Jtag || self.jtag.select(index)
    }

    /// Whether a read with this request byte is posted on the active wire.
    fn posted(&self, request: u8) -> bool {
        request & REQ_RNW != 0 && (self.mode == Mode::Jtag || request & REQ_APNDP != 0)
    }

    /// One access with WAIT retries. For a posted read the value returned belongs to the
    /// previous posted read.
    fn access(&mut self, request: u8, data: u32) -> (Ack, u32) {
        let mut retries = self.config.wait_retry;
        loop {
            let (ack, value) = match self.mode {
                Mode::Off => return (Ack::NoResponse, 0),
                Mode::Swd => {
                    let mut value = data;
                    let ack = Ack::from(self.swd.transfer(request & 0x0F, &mut value));
                    (ack, value)
                }
                Mode::Jtag => {
                    let (ack, value) = self.jtag.dp_access(request & 0x0F, data);
                    // JTAG-DP has one code for OK and FAULT: a faulted access shows up
                    // only in the sticky error bits of CTRL/STAT. The reference CMSIS-DAP
                    // firmware also answers OK here, so hosts using JTAG must check
                    // CTRL/STAT themselves to see faults.
                    let ack = match ack {
                        jtag::ACK_OK_FAULT => Ack::Ok,
                        jtag::ACK_WAIT => Ack::Wait,
                        _ => Ack::NoResponse,
                    };
                    (ack, value)
                }
            };
            if ack != Ack::Wait || retries == 0 {
                return (ack, value);
            }
            retries -= 1;
        }
    }

    /// A read whose value is final when it returns, posted or not.
    fn read_now(&mut self, request: u8) -> (Ack, u32) {
        if self.posted(request) {
            let (ack, _) = self.access(request, 0);
            if ack != Ack::Ok {
                return (ack, 0);
            }
            self.access(REQ_RDBUFF, 0)
        } else {
            self.access(request, 0)
        }
    }

    /// Runs a batch of operations in order, passing each completed read's value to `read`,
    /// and stops at the first that doesn't complete.
    pub fn run_batch(
        &mut self,
        ops: impl Iterator<Item = Op>,
        mut read: impl FnMut(u32),
    ) -> BatchResult {
        self.jtag.forget_instruction();
        let mut completed = 0u16;
        // A posted read has been issued and its value not yet collected.
        let mut pending = false;
        // A write has been issued and nothing has run since to confirm it.
        let mut unchecked_write = false;

        for op in ops {
            let request = op.request;
            if request & REQ_MATCH_MASK != 0 {
                self.config.match_mask = op.data;
                completed += 1;
                continue;
            }
            let is_read = request & REQ_RNW != 0;

            if is_read && request & REQ_MATCH_VALUE == 0 && self.posted(request) {
                let (ack, value) = self.access(request, 0);
                if ack != Ack::Ok {
                    return BatchResult { completed, ack };
                }
                if pending {
                    read(value);
                    completed += 1;
                }
                pending = true;
                unchecked_write = false;
                continue;
            }

            if pending {
                pending = false;
                let (ack, value) = self.access(REQ_RDBUFF, 0);
                if ack != Ack::Ok {
                    return BatchResult { completed, ack };
                }
                read(value);
                completed += 1;
            }

            if is_read && request & REQ_MATCH_VALUE != 0 {
                let mut tries = u32::from(self.config.match_retry) + 1;
                loop {
                    let (ack, value) = self.read_now(request);
                    if ack != Ack::Ok {
                        return BatchResult { completed, ack };
                    }
                    if value & self.config.match_mask == op.data {
                        break;
                    }
                    tries -= 1;
                    if tries == 0 {
                        return BatchResult {
                            completed,
                            ack: Ack::Mismatch,
                        };
                    }
                }
                completed += 1;
                unchecked_write = false;
            } else if is_read {
                let (ack, value) = self.access(request, 0);
                if ack != Ack::Ok {
                    return BatchResult { completed, ack };
                }
                read(value);
                completed += 1;
                unchecked_write = false;
            } else {
                let (ack, _) = self.access(request, op.data);
                if ack != Ack::Ok {
                    return BatchResult { completed, ack };
                }
                completed += 1;
                unchecked_write = true;
            }
        }

        let ack = if pending {
            let (ack, value) = self.access(REQ_RDBUFF, 0);
            if ack == Ack::Ok {
                read(value);
                completed += 1;
            }
            ack
        } else if unchecked_write {
            // A buffered write's fault shows up at the next access; read RDBUFF so the
            // batch's answer covers its last write.
            self.access(REQ_RDBUFF, 0).0
        } else {
            Ack::Ok
        };
        BatchResult { completed, ack }
    }
}
