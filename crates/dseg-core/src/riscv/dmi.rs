//! The Debug Module Interface (DMI): how a debugger reaches a RISC-V Debug Module's
//! registers.
//!
//! [`Dmi`] is the interface the [`DebugModule`](super::DebugModule) drives. Two transports
//! implement it:
//!
//! - [`JtagDtm`]: the JTAG Debug Transport Module of debug spec 0.13 and 1.0, the usual
//!   way into RISC-V chips with JTAG pins (ESP32-C3 and C6, GD32VF103, SiFive cores).
//! - [`MemoryDmi`]: Debug Module registers mapped into memory, four bytes apart, as on
//!   chips that put the Debug Module behind an Arm APB-AP; the RP2350 does this for its
//!   Hazard3 cores.

use std::time::{Duration, Instant};

use crate::jtag::{ChainPosition, ChainScan, IdCode, JtagChain, Scan, bits_of, value_of};
use crate::{Error, MemoryAccess, Probe, Result};

/// One Debug Module register access.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DmiOp {
    /// Read the register at this DMI address.
    Read(u32),
    /// Write the value to the register at this DMI address.
    Write(u32, u32),
}

/// Access to a Debug Module's registers by DMI address.
pub trait Dmi {
    /// Carries out `ops` in order and returns the values the reads returned, in order.
    /// Transports that can, send the whole batch in one probe round trip.
    fn run(&mut self, ops: &[DmiOp]) -> Result<Vec<u32>>;

    /// Reads one register.
    fn read(&mut self, address: u32) -> Result<u32> {
        Ok(self.run(&[DmiOp::Read(address)])?[0])
    }

    /// Writes one register.
    fn write(&mut self, address: u32, value: u32) -> Result<()> {
        self.run(&[DmiOp::Write(address, value)]).map(drop)
    }

    /// Sets the transport up again after the target stopped answering, for transports with
    /// a state of their own that the target loses with its power.
    fn reconnect(&mut self) -> Result<()> {
        Ok(())
    }
}

impl<D: Dmi + ?Sized> Dmi for &mut D {
    fn run(&mut self, ops: &[DmiOp]) -> Result<Vec<u32>> {
        (**self).run(ops)
    }

    fn reconnect(&mut self) -> Result<()> {
        (**self).reconnect()
    }
}

/// JTAG DTM instructions.
pub mod instruction {
    /// `IDCODE`.
    pub const IDCODE: u64 = 0x01;
    /// `dtmcs`: DTM control and status.
    pub const DTMCS: u64 = 0x10;
    /// `dmi`: Debug Module register access.
    pub const DMI: u64 = 0x11;
}

/// The JTAG DTM's `dtmcs` register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Dtmcs(pub u32);

impl Dtmcs {
    /// Writing it clears a sticky DMI error so that operations go through again.
    pub const DMIRESET: u32 = 1 << 16;
    /// Writing it cancels any DMI operation in progress.
    pub const DMIHARDRESET: u32 = 1 << 17;

    /// The DTM's version: 0 for debug spec 0.11, 1 for 0.13 and 1.0, 15 for unknown.
    pub fn version(self) -> u8 {
        (self.0 & 0xF) as u8
    }

    /// Width of DMI addresses in bits.
    pub fn abits(self) -> usize {
        ((self.0 >> 4) & 0x3F) as usize
    }

    /// The DMI's sticky status: 0 for no error, 2 for a failed operation, 3 for an
    /// operation started while another was still in progress.
    pub fn dmistat(self) -> u8 {
        ((self.0 >> 10) & 0x3) as u8
    }

    /// The fewest Run-Test/Idle cycles the DTM suggests after each DMI scan.
    pub fn idle(self) -> usize {
        ((self.0 >> 12) & 0x7) as usize
    }
}

/// The `op` field of a DMI scan: the operation shifted in.
mod op {
    pub const NOP: u64 = 0;
    pub const READ: u64 = 1;
    pub const WRITE: u64 = 2;
}

/// The `op` field a DMI scan captures: the status of the operation before it.
mod status {
    pub const SUCCESS: u64 = 0;
    pub const FAILED: u64 = 2;
    pub const BUSY: u64 = 3;
}

/// Most Run-Test/Idle cycles [`JtagDtm`] will wait after a DMI scan before giving up on a
/// DTM that keeps reporting busy.
pub const MAX_IDLE: usize = 4096;

/// Most DMI operations [`JtagDtm`] puts in one probe round trip.
pub const MAX_BATCH: usize = 64;

/// A RISC-V JTAG Debug Transport Module on a scan chain: the [`Dmi`] of most RISC-V chips
/// with JTAG pins.
///
/// A DMI scan shifts in an operation (read, write or nothing) and captures the result of
/// the operation before it, so a batch of `n` operations takes `n + 1` scans, all sent to
/// the probe at once. A DTM still busy with an operation when the next scan arrives
/// answers busy, and ignores that scan and all later ones until `dtmcs.dmireset`. The
/// operation it was busy with still completes, so only the ignored ones are sent again,
/// with more Run-Test/Idle cycles after each scan. Later batches keep that count.
#[derive(Debug)]
pub struct JtagDtm<P> {
    chain: JtagChain<P>,
    position: ChainPosition,
    dtmcs: Dtmcs,
    idle: usize,
    dmi_selected: bool,
}

impl<P: Probe> JtagDtm<P> {
    /// Opens the DTM at `position` on `chain`: reads `dtmcs` and checks that it is a debug
    /// spec 0.13 or 1.0 DTM. The device's instruction register must be at least 5 bits.
    pub fn new(mut chain: JtagChain<P>, position: ChainPosition) -> Result<Self> {
        let dtmcs = probe_dtmcs(&mut chain, &position)?;
        Ok(Self {
            chain,
            position,
            dtmcs,
            idle: dtmcs.idle(),
            dmi_selected: false,
        })
    }

    /// Finds a DTM on the chain `scan` describes and opens it.
    ///
    /// Devices are tried from the probe's TDO end, skipping those whose IDCODE marks them
    /// as an Arm debug port or an ST boundary-scan TAP. Trying a device loads the DTM's
    /// `dtmcs` instruction (0x10) into it, which a device that is not a DTM may give
    /// another meaning; open the DTM with [`new`](Self::new) where the chain holds such
    /// devices ahead of it.
    pub fn find(mut chain: JtagChain<P>, scan: &ChainScan) -> Result<Self> {
        for (index, device) in scan.devices.iter().enumerate() {
            let not_a_dtm = device
                .idcode
                .is_some_and(|id| matches!(id.manufacturer(), 0x23B | 0x020));
            if not_a_dtm || device.ir_len.is_none_or(|len| len < 5) {
                continue;
            }
            let position = scan.position(index)?;
            if let Ok(dtmcs) = probe_dtmcs(&mut chain, &position) {
                return Ok(Self {
                    chain,
                    position,
                    dtmcs,
                    idle: dtmcs.idle(),
                    dmi_selected: false,
                });
            }
        }
        Err(Error::NoTarget("no RISC-V DTM on the JTAG chain"))
    }

    /// The chain the DTM is on.
    pub fn chain(&mut self) -> &mut JtagChain<P> {
        &mut self.chain
    }

    /// Gives back the chain.
    pub fn into_chain(self) -> JtagChain<P> {
        self.chain
    }

    /// Where the DTM sits on the chain.
    pub fn position(&self) -> ChainPosition {
        self.position
    }

    /// Width of DMI addresses in bits.
    pub fn abits(&self) -> usize {
        self.dtmcs.abits()
    }

    /// Run-Test/Idle cycles spent after each DMI scan.
    pub fn idle_cycles(&self) -> usize {
        self.idle
    }

    /// Reads the DTM's IDCODE.
    pub fn idcode(&mut self) -> Result<IdCode> {
        self.dmi_selected = false;
        self.chain.select(&self.position, instruction::IDCODE)?;
        let out = self.chain.shift_device_dr(&self.position, &[0; 4], 32)?;
        Ok(IdCode(value_of(&out, 32) as u32))
    }

    /// Reads `dtmcs`.
    pub fn dtmcs(&mut self) -> Result<Dtmcs> {
        self.write_dtmcs(0)
    }

    /// Writes `value` to `dtmcs` and returns what it held before.
    fn write_dtmcs(&mut self, value: u32) -> Result<Dtmcs> {
        self.dmi_selected = false;
        self.chain.select(&self.position, instruction::DTMCS)?;
        let out = self
            .chain
            .shift_device_dr(&self.position, &bits_of(u64::from(value), 32), 32)?;
        Ok(Dtmcs(value_of(&out, 32) as u32))
    }

    /// Clears a sticky DMI error. Fails if the DTM no longer answers as itself: a line that
    /// nothing drives reads as ones, which in a DMI scan look like a DTM that stays busy.
    pub fn dmi_reset(&mut self) -> Result<()> {
        let dtmcs = self.write_dtmcs(Dtmcs::DMIRESET)?;
        if dtmcs.version() == self.dtmcs.version() && dtmcs.abits() == self.dtmcs.abits() {
            Ok(())
        } else {
            Err(Error::NoTarget("the RISC-V DTM stopped answering"))
        }
    }

    fn dmi_len(&self) -> usize {
        self.abits() + 34
    }

    fn dmi_scan(&self, op: u64, address: u32, data: u32) -> Scan {
        let value = (u64::from(address) << 34) | (u64::from(data) << 2) | op;
        self.position
            .dr_scan(&bits_of(value, self.dmi_len()), self.dmi_len())
            .then_idle(self.idle)
    }

    /// Sends `ops` as DMI scans plus a closing no-op, and returns each scan's captured
    /// `op` and `data`. A scan captures the result of the operation before it: entry 0
    /// belongs to the last operation sent earlier, and entry `i + 1` to `ops[i]`.
    fn exchange(&mut self, ops: &[DmiOp]) -> Result<Vec<(u64, u32)>> {
        let mut scans = Vec::with_capacity(ops.len() + 2);
        if !self.dmi_selected {
            scans.push(self.position.ir_scan(instruction::DMI));
        }
        let skip = scans.len();
        for &dmi_op in ops {
            scans.push(match dmi_op {
                DmiOp::Read(address) => self.dmi_scan(op::READ, address, 0),
                DmiOp::Write(address, value) => self.dmi_scan(op::WRITE, address, value),
            });
        }
        scans.push(self.dmi_scan(op::NOP, 0, 0));
        let out = self.chain.scans(&scans)?;
        self.dmi_selected = true;
        let len = self.dmi_len();
        Ok(out[skip..]
            .iter()
            .map(|scanned| {
                let value = value_of(&self.position.dr_out(scanned, len), len);
                (value & 0x3, (value >> 2) as u32)
            })
            .collect())
    }
}

/// Reads `dtmcs` from the device at `position` and checks that it is a debug spec 0.13 or
/// 1.0 DTM.
fn probe_dtmcs<P: Probe>(chain: &mut JtagChain<P>, position: &ChainPosition) -> Result<Dtmcs> {
    if position.ir_len < 5 {
        return Err(Error::InvalidArgument(
            "a RISC-V DTM has an instruction register of at least 5 bits",
        ));
    }
    chain.select(position, instruction::DTMCS)?;
    let out = chain.shift_device_dr(position, &[0; 4], 32)?;
    let dtmcs = Dtmcs(value_of(&out, 32) as u32);
    match dtmcs.version() {
        1 => {}
        0 => {
            return Err(Error::Unsupported(
                "RISC-V debug spec 0.11 DTMs (only 0.13 and 1.0 are supported)",
            ));
        }
        _ => {
            return Err(Error::Target(format!(
                "the device answered dtmcs with {:#010x}, which is not a RISC-V DTM",
                dtmcs.0
            )));
        }
    }
    if !(7..=32).contains(&dtmcs.abits()) {
        return Err(Error::Target(format!(
            "the DTM reports {}-bit DMI addresses; debug spec DTMs have 7 to 32",
            dtmcs.abits()
        )));
    }
    Ok(dtmcs)
}

impl<P: Probe> Dmi for JtagDtm<P> {
    fn run(&mut self, ops: &[DmiOp]) -> Result<Vec<u32>> {
        let mut reads = Vec::new();
        // The first operation the DTM has not accepted yet, and the accepted one whose
        // result has not been captured yet.
        let mut next = 0;
        let mut pending: Option<DmiOp> = None;
        let start = Instant::now();
        while next < ops.len() || pending.is_some() {
            let batch = &ops[next..ops.len().min(next + MAX_BATCH)];
            let captures = self.exchange(batch)?;
            let mut ignored = None;
            for (i, (result, data)) in captures.into_iter().enumerate() {
                match (result, pending) {
                    (status::SUCCESS, Some(DmiOp::Read(_))) => reads.push(data),
                    (status::SUCCESS, _) => {}
                    (status::FAILED, Some(dmi_op)) => {
                        self.dmi_reset()?;
                        return Err(Error::Target(format!(
                            "the Debug Module failed DMI operation {dmi_op:x?}"
                        )));
                    }
                    // With nothing pending, a failure is left over from before this call.
                    (status::BUSY | status::FAILED, _) => {
                        ignored = Some(result);
                        break;
                    }
                    _ => {
                        return Err(Error::Target(format!(
                            "the DTM answered a DMI scan with reserved status {result}"
                        )));
                    }
                }
                pending = batch.get(i).copied();
                next += usize::from(pending.is_some());
            }
            if let Some(result) = ignored {
                // The scan that captured this status was ignored, and so was every one
                // after it. The pending operation was not: its result comes with the next
                // scan that is accepted.
                self.dmi_reset()?;
                if self.idle >= MAX_IDLE || start.elapsed() > Duration::from_secs(2) {
                    return Err(Error::Timeout("the RISC-V DTM to finish a DMI operation"));
                }
                if result == status::BUSY {
                    self.idle = (self.idle + self.idle / 2 + 1).min(MAX_IDLE);
                }
            }
        }
        Ok(reads)
    }

    /// Resets the TAPs on the chain, checks that the same DTM answers and clears a DMI
    /// error left over from before.
    fn reconnect(&mut self) -> Result<()> {
        self.dmi_selected = false;
        self.chain.reset()?;
        let dtmcs = probe_dtmcs(&mut self.chain, &self.position)?;
        if dtmcs.abits() != self.dtmcs.abits() {
            return Err(Error::Target(
                "another RISC-V DTM answers than the one the session was opened on".into(),
            ));
        }
        self.dmi_reset()
    }
}

/// A Debug Module whose registers are mapped into memory, register `n` at
/// `base + 4 * n`: the layout of a Debug Module behind an Arm APB-AP.
#[derive(Debug)]
pub struct MemoryDmi<M> {
    mem: M,
    base: u64,
}

impl<M: MemoryAccess> MemoryDmi<M> {
    /// The Debug Module at `base` in `mem`.
    pub fn new(mem: M, base: u64) -> Self {
        Self { mem, base }
    }

    /// The memory the Debug Module is reached through.
    pub fn memory(&mut self) -> &mut M {
        &mut self.mem
    }

    /// Gives back the memory access.
    pub fn into_memory(self) -> M {
        self.mem
    }
}

impl<M: MemoryAccess> Dmi for MemoryDmi<M> {
    fn run(&mut self, ops: &[DmiOp]) -> Result<Vec<u32>> {
        let mut reads = Vec::new();
        for op in ops {
            match *op {
                DmiOp::Read(address) => {
                    reads.push(self.mem.read_u32(self.base + 4 * u64::from(address))?)
                }
                DmiOp::Write(address, value) => self
                    .mem
                    .write_u32(self.base + 4 * u64::from(address), value)?,
            }
        }
        Ok(reads)
    }
}
