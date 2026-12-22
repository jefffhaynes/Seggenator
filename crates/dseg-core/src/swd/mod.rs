//! Serial Wire Debug at the bit level, for probes that clock raw cycles on SWDIO instead of
//! running SWD transfers in their firmware, such as SEGGER's J-Link.
//!
//! [`SwdIo`] is what such a probe provides: clock a run of [`Cycles`], driving SWDIO in
//! some and releasing it in others, and return the level sampled in each. [`SwdHost`]
//! builds debug-port and access-port transfers out of those cycles, following the SWD
//! protocol of the Arm Debug Interface (ADIv5, part B4), and gives them the meaning
//! [`Probe::transfer`](crate::Probe::transfer) promises:
//!
//! - **Posted reads.** On the wire, an access-port read returns the result of the access
//!   port's previous read and starts a new one. Each run of access-port reads is sent back
//!   to back and followed by a read of `RDBUFF`, which returns the last result, so every
//!   read the caller asked for returns its own register's value.
//! - **Writes that fail later.** An access port acknowledges a write before it carries it
//!   out; a failure shows as FAULT on the next access. A batch that ends with an
//!   access-port write reads `RDBUFF` after it, so the failure is reported in that batch.
//! - **WAIT, many transfers to a command.** A batch goes to the probe as one run of cycles,
//!   with every transfer's data phase in place, before any acknowledge has been seen.
//!   That only works if a WAIT or FAULT acknowledge leaves the target expecting the data
//!   phase anyway, which is what overrun detection (`CTRL/STAT.ORUNDETECT`) does: the
//!   target then also answers every later transfer FAULT (`STICKYORUN`) until the host
//!   clears it, so nothing after the WAIT takes effect. The host sets `ORUNDETECT` in
//!   every `CTRL/STAT` write (and once, by reading `CTRL/STAT` and writing it back, before
//!   the first access-port transfer after a line reset), hides it from `CTRL/STAT` reads,
//!   and after a WAIT clears `STICKYORUN` and sends the batch again from the transfer that
//!   got it, after a few idle cycles that double with each retry. If the debug port
//!   dropped a buffered write when the WAIT came (`WDATAERR`), the batch is sent again
//!   from that write. After a FAULT it clears `STICKYORUN` too, leaving the error that
//!   caused the FAULT for the caller to clear, as with any probe.
//! - **Without overrun detection** (after a line reset, until the host has set it, or
//!   always once turned off with [`SwdHost::set_overrun_detection`]), a WAIT or FAULT
//!   would leave the target out of step with the cycles that follow, so each transfer
//!   goes to the probe in two calls: the request and acknowledge, then the data phase, or
//!   just the turnaround if the acknowledge was not OK. This is only for the few
//!   debug-port transfers of connecting, normally.
//! - **`TARGETSEL`.** No target acknowledges a `TARGETSEL` write, so
//!   [`SwdHost::write_targetsel`] clocks its data phase without looking at the
//!   acknowledge.
//!
//! [`sim`] puts a target's SW-DP, at the wire level, in front of any
//! [`Probe`](crate::Probe), so that hosts built on this module can be tested without
//! hardware.

use std::time::{Duration, Instant};

use dseg_proto::{Access, Ack, Port, TransferOp};

use crate::{Error, Result};

pub mod sim;

/// A run of SWD clock cycles, in each of which the host either drives SWDIO to a level or
/// releases it (for a turnaround, or for the target to drive).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cycles {
    len: usize,
    drive: Vec<u8>,
    level: Vec<u8>,
}

impl Cycles {
    /// No cycles.
    pub fn new() -> Self {
        Self::default()
    }

    /// Cycles from packed direction and level bits, least significant bit first: a set
    /// bit in `drive` drives SWDIO in that cycle, to the matching bit of `level`. Bits of
    /// `level` where `drive` is clear are ignored.
    pub fn from_packed(len: usize, drive: &[u8], level: &[u8]) -> Self {
        let mut cycles = Self::new();
        for i in 0..len {
            let driven = bit(drive, i);
            cycles.push(driven, driven && bit(level, i));
        }
        cycles
    }

    /// Number of cycles.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether there are no cycles.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Bits that are set in the cycles where the host drives SWDIO, packed least
    /// significant bit first.
    pub fn drive(&self) -> &[u8] {
        &self.drive
    }

    /// The levels the host drives, packed like [`drive`](Self::drive), 0 where it releases
    /// SWDIO.
    pub fn levels(&self) -> &[u8] {
        &self.level
    }

    /// The host's level in cycle `i`, or `None` where it releases SWDIO.
    pub fn get(&self, i: usize) -> Option<bool> {
        (i < self.len && bit(&self.drive, i)).then(|| bit(&self.level, i))
    }

    /// One cycle driving SWDIO to `level`.
    pub fn out(&mut self, level: bool) {
        self.push(true, level);
    }

    /// `count` cycles driving the low bits of `value`, least significant first.
    pub fn out_bits(&mut self, value: u64, count: usize) {
        for i in 0..count {
            self.out(i < 64 && (value >> i) & 1 == 1);
        }
    }

    /// `count` cycles with SWDIO released.
    pub fn release(&mut self, count: usize) {
        for _ in 0..count {
            self.push(false, false);
        }
    }

    /// `count` idle cycles: SWDIO driven low.
    pub fn idle(&mut self, count: usize) {
        for _ in 0..count {
            self.out(false);
        }
    }

    /// Appends cycles `start..end` of `other`.
    pub fn extend_from(&mut self, other: &Cycles, start: usize, end: usize) {
        for i in start..end.min(other.len) {
            let driven = bit(&other.drive, i);
            self.push(driven, driven && bit(&other.level, i));
        }
    }

    fn push(&mut self, drive: bool, level: bool) {
        let (byte, mask) = (self.len / 8, 1u8 << (self.len % 8));
        if byte == self.drive.len() {
            self.drive.push(0);
            self.level.push(0);
        }
        if drive {
            self.drive[byte] |= mask;
            if level {
                self.level[byte] |= mask;
            }
        }
        self.len += 1;
    }
}

/// Bit `i` of bits packed least significant bit first; 0 past the end.
pub fn bit(bytes: &[u8], i: usize) -> bool {
    bytes.get(i / 8).is_some_and(|b| (b >> (i % 8)) & 1 == 1)
}

/// A probe that clocks raw SWD cycles.
pub trait SwdIo {
    /// The most cycles one [`swd_io`](Self::swd_io) call may clock. At least
    /// [`MIN_IO_CYCLES`].
    fn max_cycles(&self) -> usize;

    /// Clocks `cycles` and returns the level of SWDIO in each, packed least significant
    /// bit first (`cycles.len().div_ceil(8)` bytes). The level of a cycle is the one just
    /// before its rising edge, the way CMSIS-DAP's reference firmware samples, so the
    /// acknowledge of a transfer is in the three cycles after the turnaround that follows
    /// the request. A probe that samples at another point in the cycle moves its samples
    /// to match.
    fn swd_io(&mut self, cycles: &Cycles) -> Result<Vec<u8>>;
}

impl<T: SwdIo + ?Sized> SwdIo for &mut T {
    fn max_cycles(&self) -> usize {
        (**self).max_cycles()
    }
    fn swd_io(&mut self, cycles: &Cycles) -> Result<Vec<u8>> {
        (**self).swd_io(cycles)
    }
}

/// Cycles of one transfer: the 8-bit request, a turnaround, the 3-bit acknowledge, then
/// for a read 32 data bits, their parity and a turnaround, and for a write a turnaround,
/// 32 data bits and their parity.
pub const TRANSFER_CYCLES: usize = 46;

/// The fewest cycles an [`SwdIo`] must take in one call: a line reset and a few transfers,
/// which is what recovering from a WAIT needs.
pub const MIN_IO_CYCLES: usize = 256;

/// Offset of the acknowledge within a transfer.
const ACK_OFFSET: usize = 9;

/// Offset of read data within a transfer.
const READ_DATA_OFFSET: usize = 12;

/// Idle cycles after every write, which give the access port time to carry it out before
/// the next request.
const IDLE_AFTER_WRITE: usize = 2;

/// Idle cycles that end every run of transfers, so that the last one completes before the
/// probe stops the clock.
const IDLE_AT_END: usize = 8;

/// Acknowledges, as the three bits arrive (first bit least significant).
const ACK_OK: u8 = 0b001;
const ACK_WAIT: u8 = 0b010;
const ACK_FAULT: u8 = 0b100;

/// Debug-port register addresses.
const DP_DPIDR: u8 = 0x0;
const DP_ABORT: u8 = 0x0;
const DP_CTRL_STAT: u8 = 0x4;
const DP_SELECT: u8 = 0x8;
const DP_RDBUFF: u8 = 0xC;
const DP_TARGETSEL: u8 = 0xC;

/// `CTRL/STAT` bits.
const CTRL_ORUNDETECT: u32 = 1 << 0;
const CTRL_WDATAERR: u32 = 1 << 7;

/// `ABORT` bits.
const ABORT_WDERRCLR: u32 = 1 << 3;
const ABORT_ORUNERRCLR: u32 = 1 << 4;

/// How long the host keeps sending a batch again while the target answers WAIT with no
/// transfer getting through, and the fewest times it tries regardless. Unit tests use 1 ms,
/// so a test that depends on the timeout fails on every machine rather than only on a slow
/// one.
const WAIT_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(1)
} else {
    Duration::from_millis(500)
};
const MIN_WAIT_RETRIES: u32 = 8;

/// Idle cycles before a batch is sent again after a WAIT, doubling from the first up to
/// the last, to give a slow access port time.
const RETRY_IDLE_FIRST: usize = 8;
const RETRY_IDLE_MAX: usize = 1024;

/// Learned idle cycles after access-port writes (see
/// [`SwdHost::ap_write_idle_cycles`]): the first amount, the most, and how many
/// access-port writes must go through without a WAIT after one before the amount is
/// halved to try less again.
const WRITE_IDLE_FIRST: usize = 2;
const WRITE_IDLE_MAX: usize = 64;
const WRITE_IDLE_DECAY_AFTER: usize = 4096;

/// The 8-bit request of a transfer, least significant bit first on the wire: start (1),
/// APnDP, RnW, A[2], A[3], even parity of those four, stop (0) and park (1).
pub fn request(port: Port, read: bool, address: u8) -> u8 {
    let ap = port == Port::Ap;
    let a2 = address & 0x4 != 0;
    let a3 = address & 0x8 != 0;
    let parity = ap ^ read ^ a2 ^ a3;
    1 | (u8::from(ap) << 1)
        | (u8::from(read) << 2)
        | (u8::from(a2) << 3)
        | (u8::from(a3) << 4)
        | (u8::from(parity) << 5)
        | (1 << 7)
}

/// Appends one transfer: [`TRANSFER_CYCLES`] cycles, with the host driving the request and
/// a write's data, and releasing SWDIO for the turnarounds, the acknowledge and a read's
/// data.
pub fn push_transfer(cycles: &mut Cycles, op: TransferOp) {
    cycles.out_bits(u64::from(request(op.port, op.is_read(), op.address)), 8);
    cycles.release(4);
    match op.access {
        Access::Read => cycles.release(34),
        Access::Write(value) => {
            cycles.release(1);
            cycles.out_bits(u64::from(value), 32);
            cycles.out(value.count_ones() % 2 == 1);
        }
    }
}

/// Appends a `TARGETSEL` write: its request, five released cycles (turnaround, the
/// acknowledge no target drives, turnaround), then the value and its parity, driven.
pub fn push_targetsel(cycles: &mut Cycles, targetsel: u32) {
    cycles.out_bits(u64::from(request(Port::Dp, false, DP_TARGETSEL)), 8);
    cycles.release(5);
    cycles.out_bits(u64::from(targetsel), 32);
    cycles.out(targetsel.count_ones() % 2 == 1);
}

/// Reads the acknowledge, and for a read the data, of the transfer that starts at
/// `offset` in `sampled`.
fn parse(sampled: &[u8], offset: usize, read: bool) -> std::result::Result<u32, Ack> {
    let ack = (0..3).fold(0u8, |acc, i| {
        acc | (u8::from(bit(sampled, offset + ACK_OFFSET + i)) << i)
    });
    match ack {
        ACK_OK => {}
        ACK_WAIT => return Err(Ack::Wait),
        ACK_FAULT => return Err(Ack::Fault),
        // All high is nobody driving the line; anything else is a protocol error, which
        // the caller sees the same way: the target did not answer.
        _ => return Err(Ack::NoResponse),
    }
    if !read {
        return Ok(0);
    }
    let start = offset + READ_DATA_OFFSET;
    let value = (0..32).fold(0u32, |acc, i| {
        acc | (u32::from(bit(sampled, start + i)) << i)
    });
    if bit(sampled, start + 32) != (value.count_ones() % 2 == 1) {
        return Err(Ack::ParityError);
    }
    Ok(value)
}

/// One transfer on the wire, standing for (part of) one operation of the caller's batch.
#[derive(Clone, Copy, Debug)]
struct WireOp {
    op: TransferOp,
    /// Index, in the caller's batch, of the operation this transfer belongs to.
    owner: usize,
    /// For a read, the index in the caller's batch of the read whose value its data
    /// carries: itself for a debug-port read, the access-port read before it for a posted
    /// read, none for the first read of a run.
    delivers: Option<usize>,
    /// The value is `CTRL/STAT`, whose `ORUNDETECT` the caller does not see.
    hide_orundetect: bool,
    /// Writing this sets (`Some(true)`) or may clear (`Some(false)`) `ORUNDETECT`.
    overrun_detect_after: Option<bool>,
}

impl WireOp {
    /// The operation of the caller's batch reported as failing when this transfer fails:
    /// the read whose value it would have returned, or else its own.
    fn blame(&self) -> usize {
        self.delivers.unwrap_or(self.owner)
    }
}

/// What the host knows about the target's debug port. See the [module docs](self).
#[derive(Clone, Debug)]
pub struct SwdHost {
    /// Whether to use overrun detection at all.
    use_overrun_detect: bool,
    /// `CTRL/STAT.ORUNDETECT` is known to be set, so transfers can go many to a call.
    overrun_detect: bool,
    /// The last line reset or `TARGETSEL` write has not been followed by a `DPIDR` read,
    /// which the protocol requires before anything else.
    idr_needed: bool,
    /// `SELECT` as last written, if known.
    select: Option<u32>,
    /// Transfers sent again after a WAIT.
    wait_retries: usize,
    /// Idle cycles after every access-port transfer in a batch.
    ap_idle: usize,
    /// Learned idle cycles after every access-port write in a batch, on top of
    /// [`IDLE_AFTER_WRITE`].
    write_idle: usize,
    /// Access-port writes acknowledged since `write_idle` last changed.
    writes_since_change: usize,
}

impl Default for SwdHost {
    fn default() -> Self {
        Self::new()
    }
}

/// The acknowledge of one transfer, with the value for an OK read.
type Outcome = std::result::Result<u32, Ack>;

impl SwdHost {
    /// A host that knows nothing of the target yet, with overrun detection on.
    pub fn new() -> Self {
        Self {
            use_overrun_detect: true,
            overrun_detect: false,
            idr_needed: true,
            select: None,
            wait_retries: 0,
            ap_idle: 0,
            write_idle: 0,
            writes_since_change: 0,
        }
    }

    /// Turns the use of overrun detection on (the default) or off. Without it, every
    /// transfer waits for its acknowledge before its data phase is sent, which costs two
    /// round trips to the probe per transfer; see the [module docs](self).
    pub fn set_overrun_detection(&mut self, enabled: bool) {
        self.use_overrun_detect = enabled;
        if !enabled {
            self.overrun_detect = false;
        }
    }

    /// Sets how many idle cycles follow every access-port transfer when transfers go many
    /// to a call (none by default). An access port still busy with one access answers the
    /// next with WAIT, and with overrun detection on, everything after a WAIT in the same
    /// run of cycles is ignored and sent again, so a target whose bus is slow for the
    /// clock can be faster with a few idle cycles after each access.
    pub fn set_ap_idle_cycles(&mut self, cycles: usize) {
        self.ap_idle = cycles;
    }

    /// Idle cycles after every access-port transfer; see
    /// [`set_ap_idle_cycles`](Self::set_ap_idle_cycles).
    pub fn ap_idle_cycles(&self) -> usize {
        self.ap_idle
    }

    /// Idle cycles the host has learned to leave after every access-port write, on top of
    /// the two every write gets.
    ///
    /// A MEM-AP carries out a write after its data phase, so the transfer right after an
    /// access-port write is the one most likely to find the access port still busy: an
    /// nRF5340 at 4 MHz answers WAIT to the first `DRW` read after every `TAR` write unless
    /// about half a microsecond passes in between. With overrun detection on, that WAIT
    /// costs the rest of the batch, so the host raises this amount (from 2, doubling, up
    /// to 64) whenever a transfer right after an access-port write in the same batch is
    /// answered WAIT, and halves it again after 4096 access-port writes in a row that
    /// need nothing more, to find out whether less will do.
    pub fn ap_write_idle_cycles(&self) -> usize {
        self.write_idle
    }

    /// Whether transfers currently go many to a call, with overrun detection.
    pub fn batching(&self) -> bool {
        self.overrun_detect
    }

    /// How many times a transfer was sent again after a WAIT.
    pub fn wait_retries(&self) -> usize {
        self.wait_retries
    }

    /// Forgets everything known about the target, as after connecting.
    pub fn reset(&mut self) {
        *self = Self {
            use_overrun_detect: self.use_overrun_detect,
            wait_retries: self.wait_retries,
            ap_idle: self.ap_idle,
            write_idle: self.write_idle,
            ..Self::new()
        };
    }

    /// Clocks out `bit_count` bits on SWDIO, least significant bit of `bits[0]` first. A
    /// line reset among them makes the host forget the debug port's state.
    pub fn sequence(&mut self, io: &mut impl SwdIo, bit_count: u16, bits: &[u8]) -> Result<()> {
        let count = usize::from(bit_count);
        if bits.len() < count.div_ceil(8) {
            return Err(Error::InvalidArgument(
                "sequence shorter than its bit count",
            ));
        }
        let mut cycles = Cycles::new();
        let mut highs = 0;
        let mut line_reset = false;
        for i in 0..count {
            let level = bit(bits, i);
            cycles.out(level);
            highs = if level { highs + 1 } else { 0 };
            line_reset |= highs >= 50;
        }
        let max = io.max_cycles().max(MIN_IO_CYCLES);
        let mut start = 0;
        while start < cycles.len() {
            let end = (start + max).min(cycles.len());
            let mut chunk = Cycles::new();
            chunk.extend_from(&cycles, start, end);
            io.swd_io(&chunk)?;
            start = end;
        }
        if line_reset {
            self.forget();
        }
        Ok(())
    }

    /// Writes `TARGETSEL` on a multi-drop bus, ignoring the acknowledge no target drives.
    /// The protocol requires a `DPIDR` read next.
    pub fn write_targetsel(&mut self, io: &mut impl SwdIo, targetsel: u32) -> Result<()> {
        let mut cycles = Cycles::new();
        push_targetsel(&mut cycles, targetsel);
        cycles.idle(IDLE_AFTER_WRITE);
        io.swd_io(&cycles)?;
        // Another debug port, whose state the host has not seen.
        self.forget();
        Ok(())
    }

    /// After a line reset, or on selecting another debug port: until a `DPIDR` read,
    /// nothing else is accepted, and nothing is known of `SELECT` or `ORUNDETECT`.
    fn forget(&mut self) {
        self.overrun_detect = false;
        self.idr_needed = true;
        self.select = None;
    }

    /// Runs `ops` with the semantics of [`Probe::transfer`](crate::Probe::transfer).
    pub fn transfer(
        &mut self,
        io: &mut impl SwdIo,
        ops: &[TransferOp],
        reads: &mut Vec<u32>,
    ) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }
        if ops.iter().any(|op| op.port == Port::Ap) {
            self.enable_overrun_detect(io)?;
        }
        let wire = self.plan(ops);
        let requested = ops.len();
        // reads.len() before each wire transfer, for sending again from an earlier one.
        let mut reads_at = vec![reads.len(); wire.len()];
        let mut next = 0;
        // The current stall: when the target first answered WAIT, and how many times the
        // batch has been sent again since. Both start over once a transfer past every one
        // acknowledged before (`furthest`) goes through, so the timeout bounds one stall,
        // not the whole of a long transfer that meets many brief ones.
        let mut furthest = 0;
        let mut first_wait: Option<Instant> = None;
        let mut retries = 0u32;
        let mut retry_idle = 0;
        while next < wire.len() {
            let batched = self.overrun_detect;
            let batch_start = next;
            let outcomes = if batched {
                self.run_batched(io, &wire[next..], retry_idle)?
            } else {
                vec![self.run_exact(io, wire[next].op, retry_idle)?]
            };
            retry_idle = 0;
            let mut failure = None;
            for (k, outcome) in (next..).zip(outcomes) {
                reads_at[k] = reads.len();
                match outcome {
                    Ok(value) => {
                        let w = &wire[k];
                        self.acknowledged(w);
                        if w.delivers.is_some() {
                            reads.push(if w.hide_orundetect {
                                value & !CTRL_ORUNDETECT
                            } else {
                                value
                            });
                        }
                        next = k + 1;
                        if next > furthest {
                            furthest = next;
                            first_wait = None;
                            retries = 0;
                        }
                    }
                    Err(ack) => {
                        failure = Some((k, ack));
                        break;
                    }
                }
            }
            let Some((k, ack)) = failure else {
                continue;
            };
            let fail = |ack| Error::Ack {
                ack,
                completed: wire[k].blame(),
                requested,
            };
            match ack {
                Ack::Wait => {
                    if batched && k > batch_start {
                        let before = wire[k - 1].op;
                        if before.port == Port::Ap && !before.is_read() {
                            // The access port was still carrying out the write.
                            self.write_idle =
                                (self.write_idle * 2).clamp(WRITE_IDLE_FIRST, WRITE_IDLE_MAX);
                            self.writes_since_change = 0;
                        }
                    }
                    let started = *first_wait.get_or_insert_with(Instant::now);
                    if retries >= MIN_WAIT_RETRIES && started.elapsed() >= WAIT_TIMEOUT {
                        if batched {
                            // Best effort: leave STICKYORUN clear for the caller.
                            let _ = self.clear_overrun(io, false);
                        }
                        return Err(fail(Ack::Wait));
                    }
                    retries += 1;
                    self.wait_retries += 1;
                    retry_idle = (RETRY_IDLE_FIRST << retries.min(16)).min(RETRY_IDLE_MAX);
                    next = k;
                    if batched {
                        let ctrl = self.clear_overrun(io, true).map_err(|e| match e {
                            Error::Ack { ack, .. } => fail(ack),
                            other => other,
                        })?;
                        if ctrl.is_some_and(|c| c & CTRL_WDATAERR != 0) {
                            // The debug port dropped a write it had buffered: send again
                            // from the last access-port write before the WAIT.
                            if let Some(j) = (0..k)
                                .rev()
                                .find(|&j| wire[j].op.port == Port::Ap && !wire[j].op.is_read())
                            {
                                next = j;
                            }
                        }
                    }
                    reads.truncate(reads_at[next]);
                }
                Ack::Fault => {
                    if batched {
                        // Leave only the error the caller has to clear, as on a probe
                        // that runs transfers one at a time.
                        self.clear_overrun(io, false)?;
                    }
                    return Err(fail(Ack::Fault));
                }
                other => {
                    if batched || other == Ack::NoResponse {
                        // The target is gone, or out of step with the cycles that
                        // followed: it needs a line reset, which the caller sends by
                        // connecting again.
                        self.forget();
                    }
                    return Err(fail(other));
                }
            }
        }
        Ok(())
    }

    /// Sends as many of `wire` as fit one call, back to back, after `idle` idle cycles,
    /// and returns the outcome of each up to and including the first that failed.
    fn run_batched(
        &mut self,
        io: &mut impl SwdIo,
        wire: &[WireOp],
        idle: usize,
    ) -> Result<Vec<Outcome>> {
        let max = io.max_cycles().max(MIN_IO_CYCLES);
        let mut cycles = Cycles::new();
        cycles.idle(idle);
        let mut offsets = Vec::new();
        for w in wire {
            let after = match (w.op.port, w.op.is_read()) {
                (Port::Ap, true) => self.ap_idle,
                (Port::Ap, false) => IDLE_AFTER_WRITE + self.write_idle + self.ap_idle,
                (Port::Dp, true) => 0,
                (Port::Dp, false) => IDLE_AFTER_WRITE,
            };
            if !offsets.is_empty() && cycles.len() + TRANSFER_CYCLES + after + IDLE_AT_END > max {
                break;
            }
            offsets.push((cycles.len(), w.op.is_read()));
            push_transfer(&mut cycles, w.op);
            cycles.idle(after);
            // A write that may turn overrun detection off ends the batch: what follows
            // must wait for its acknowledge.
            if w.overrun_detect_after == Some(false) {
                break;
            }
        }
        cycles.idle(IDLE_AT_END);
        let sampled = io.swd_io(&cycles)?;
        let mut outcomes = Vec::with_capacity(offsets.len());
        for (offset, read) in offsets {
            let outcome = parse(&sampled, offset, read);
            let failed = outcome.is_err();
            outcomes.push(outcome);
            if failed {
                break;
            }
        }
        Ok(outcomes)
    }

    /// Sends one transfer the slow and exact way, for when the target may not keep the
    /// data phase after a WAIT or FAULT: the request and acknowledge in one call, then,
    /// knowing the acknowledge, the data phase (or just the turnaround) in a second.
    fn run_exact(&mut self, io: &mut impl SwdIo, op: TransferOp, idle: usize) -> Result<Outcome> {
        let read = op.is_read();
        let mut head = Cycles::new();
        head.idle(idle);
        let start = head.len();
        head.out_bits(u64::from(request(op.port, read, op.address)), 8);
        // Turnaround and acknowledge; for a write, also the turnaround after it, which
        // comes whatever the acknowledge.
        head.release(if read { 4 } else { 5 });
        let sampled = io.swd_io(&head)?;
        let ack = (0..3).fold(0u8, |acc, i| {
            acc | (u8::from(bit(&sampled, start + ACK_OFFSET + i)) << i)
        });
        let mut tail = Cycles::new();
        let outcome = match (ack, op.access) {
            (ACK_OK, Access::Read) => {
                tail.release(34);
                tail.idle(IDLE_AT_END);
                let sampled = io.swd_io(&tail)?;
                let value = (0..32).fold(0u32, |acc, i| acc | (u32::from(bit(&sampled, i)) << i));
                if bit(&sampled, 32) == (value.count_ones() % 2 == 1) {
                    Ok(value)
                } else {
                    Err(Ack::ParityError)
                }
            }
            (ACK_OK, Access::Write(value)) => {
                tail.out_bits(u64::from(value), 32);
                tail.out(value.count_ones() % 2 == 1);
                tail.idle(IDLE_AFTER_WRITE + IDLE_AT_END);
                io.swd_io(&tail)?;
                Ok(0)
            }
            (ACK_WAIT | ACK_FAULT, access) => {
                // The turnaround back to the host after a read's acknowledge.
                if matches!(access, Access::Read) {
                    tail.release(1);
                }
                tail.idle(IDLE_AT_END);
                io.swd_io(&tail)?;
                Err(if ack == ACK_WAIT {
                    Ack::Wait
                } else {
                    Ack::Fault
                })
            }
            _ => Err(Ack::NoResponse),
        };
        Ok(outcome)
    }

    /// Turns `ops` into wire transfers: posted reads followed by `RDBUFF` reads,
    /// `ORUNDETECT` added to `CTRL/STAT` writes, and an `RDBUFF` read after a final
    /// access-port write.
    fn plan(&self, ops: &[TransferOp]) -> Vec<WireOp> {
        let mut wire = Vec::with_capacity(ops.len() + 2);
        // The access-port read whose value RDBUFF holds and nothing has returned yet.
        let mut pending: Option<usize> = None;
        let mut bank = self.select.map(|s| s & 0xF);
        let rdbuff = |owner: usize, delivers: Option<usize>| WireOp {
            op: TransferOp::dp_read(DP_RDBUFF),
            owner,
            delivers,
            hide_orundetect: false,
            overrun_detect_after: None,
        };
        for (i, &op) in ops.iter().enumerate() {
            let ap_read = op.port == Port::Ap && op.is_read();
            if !ap_read && let Some(p) = pending.take() {
                wire.push(rdbuff(p, Some(p)));
            }
            let mut op = op;
            let mut hide_orundetect = false;
            let mut overrun_detect_after = None;
            if op.port == Port::Dp {
                match (op.address, op.access) {
                    (DP_CTRL_STAT, Access::Write(value)) if bank == Some(0) => {
                        if self.use_overrun_detect {
                            op.access = Access::Write(value | CTRL_ORUNDETECT);
                        }
                        overrun_detect_after =
                            Some(self.use_overrun_detect || value & CTRL_ORUNDETECT != 0);
                    }
                    (DP_CTRL_STAT, Access::Write(_)) => overrun_detect_after = Some(false),
                    (DP_CTRL_STAT, Access::Read) => hide_orundetect = bank == Some(0),
                    (DP_SELECT, Access::Write(value)) => bank = Some(value & 0xF),
                    _ => {}
                }
            }
            let delivers = if ap_read {
                pending.replace(i)
            } else if op.is_read() {
                Some(i)
            } else {
                None
            };
            wire.push(WireOp {
                op,
                owner: i,
                delivers,
                hide_orundetect,
                overrun_detect_after,
            });
        }
        match (pending, ops.last()) {
            (Some(p), _) => wire.push(rdbuff(p, Some(p))),
            (None, Some(last)) if last.port == Port::Ap && !last.is_read() => {
                wire.push(rdbuff(ops.len() - 1, None));
            }
            _ => {}
        }
        wire
    }

    /// Updates what the host knows after `w` was acknowledged OK.
    fn acknowledged(&mut self, w: &WireOp) {
        match (w.op.port, w.op.address, w.op.access) {
            (Port::Dp, DP_DPIDR, Access::Read) => self.idr_needed = false,
            (Port::Dp, DP_SELECT, Access::Write(value)) => self.select = Some(value),
            (Port::Ap, _, Access::Write(_)) => {
                self.writes_since_change += 1;
                if self.writes_since_change >= WRITE_IDLE_DECAY_AFTER && self.write_idle > 0 {
                    self.write_idle /= 2;
                    self.writes_since_change = 0;
                }
            }
            _ => {}
        }
        if let Some(on) = w.overrun_detect_after {
            self.overrun_detect = on;
        }
    }

    /// Sets `ORUNDETECT` before the first access-port transfer since a line reset, by
    /// reading `CTRL/STAT` and writing it back with the bit set. Sticky flags and
    /// acknowledges in `CTRL/STAT` are read only, so the write changes nothing else.
    /// Skipped when the host cannot address `CTRL/STAT` for sure; transfers then wait for
    /// each acknowledge.
    fn enable_overrun_detect(&mut self, io: &mut impl SwdIo) -> Result<()> {
        if self.overrun_detect
            || !self.use_overrun_detect
            || self.idr_needed
            || self.select.map(|s| s & 0xF) != Some(0)
        {
            return Ok(());
        }
        let Ok(ctrl) = self.run_exact(io, TransferOp::dp_read(DP_CTRL_STAT), 0)? else {
            return Ok(());
        };
        let write = TransferOp::dp_write(DP_CTRL_STAT, ctrl | CTRL_ORUNDETECT);
        self.overrun_detect = self.run_exact(io, write, 0)?.is_ok();
        Ok(())
    }

    /// After a WAIT or FAULT with overrun detection on: clears `STICKYORUN`, and if
    /// `after_wait`, first reads `CTRL/STAT` (when `SELECT` is known to address it) and
    /// also clears `WDATAERR`. Other sticky flags are left for the caller. Returns
    /// `CTRL/STAT` as it was, if read.
    fn clear_overrun(&mut self, io: &mut impl SwdIo, after_wait: bool) -> Result<Option<u32>> {
        let read_ctrl = after_wait && self.select.map(|s| s & 0xF) == Some(0);
        let mut cycles = Cycles::new();
        if read_ctrl {
            push_transfer(&mut cycles, TransferOp::dp_read(DP_CTRL_STAT));
        }
        let abort_at = cycles.len();
        let clear = if after_wait {
            ABORT_ORUNERRCLR | ABORT_WDERRCLR
        } else {
            ABORT_ORUNERRCLR
        };
        push_transfer(&mut cycles, TransferOp::dp_write(DP_ABORT, clear));
        cycles.idle(IDLE_AFTER_WRITE + IDLE_AT_END);
        let sampled = io.swd_io(&cycles)?;
        let ctrl = if read_ctrl {
            Some(parse(&sampled, 0, true).map_err(|ack| self.lost(ack))?)
        } else {
            None
        };
        parse(&sampled, abort_at, false).map_err(|ack| self.lost(ack))?;
        Ok(ctrl)
    }

    /// The error for a recovery transfer that was not acknowledged OK: the target is out of
    /// reach until the caller connects again.
    fn lost(&mut self, ack: Ack) -> Error {
        self.forget();
        Error::Ack {
            ack,
            completed: 0,
            requested: 1,
        }
    }
}

#[cfg(test)]
mod tests;
