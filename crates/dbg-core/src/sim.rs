//! A simulated target behind the [`Probe`] trait.
//!
//! [`SimTarget`] models an ADIv5 SW-DP with one AHB MEM-AP (APSEL 0) in front of a 32-bit
//! address space holding word-addressed RAM and the Cortex-M debug registers. It is precise
//! where host code is easy to get wrong (DP banking, power-up acknowledges, sticky errors,
//! MEM-AP auto-increment wrapping at 1 KiB) and deliberately simple elsewhere:
//!
//! - Only 32-bit MEM-AP accesses are supported.
//! - The core does not execute code. Resuming it behaves as though the code at PC were a
//!   function that returns [`SimTarget::call_result`] at once: R0 takes that value, PC takes
//!   the value of LR and the core halts again. Each such call is recorded in
//!   [`SimTarget::calls`].
//! - A single step advances PC by 2.
//!
//! [`FrameLoopback`] wraps any [`Probe`] in the wire protocol, playing the part of probe
//! firmware, so that [`ProtocolProbe`](crate::ProtocolProbe) can be tested end to end.

use std::collections::BTreeMap;

use dbg_proto::{
    Access, Ack, Capabilities, Command, FirmwareVersion, Port, ProbeInfo, ReadValues, Request,
    Response, Status, TransferOp, TransferResult, Wire,
};

use crate::cortex_m::{self, regs as scs};
use crate::probe::{Probe, Transport};
use crate::{Error, Result};

/// DPIDR reported by the simulated debug port: an Arm SW-DP, DPv1.
pub const SIM_DPIDR: u32 = 0x2BA0_1477;

/// IDR reported by the simulated MEM-AP: an Arm AHB-AP.
pub const SIM_AP_IDR: u32 = 0x2477_0011;

/// CPUID reported by the simulated core: Cortex-M4 r0p1.
pub const SIM_CPUID: u32 = 0x410F_C241;

const CTRL_CDBGPWRUPREQ: u32 = 1 << 28;
const CTRL_CSYSPWRUPREQ: u32 = 1 << 30;
const CTRL_STICKYERR: u32 = 1 << 5;
const CTRL_STICKYCMP: u32 = 1 << 4;
const CTRL_STICKYORUN: u32 = 1 << 1;
const CTRL_WDATAERR: u32 = 1 << 7;

const ABORT_STKCMPCLR: u32 = 1 << 1;
const ABORT_STKERRCLR: u32 = 1 << 2;
const ABORT_WDERRCLR: u32 = 1 << 3;
const ABORT_ORUNERRCLR: u32 = 1 << 4;

/// Registers of one simulated call, captured when the core was resumed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimCall {
    /// R0 to R15 at the moment of the resume.
    pub regs: [u32; 16],
    /// xPSR at the moment of the resume.
    pub xpsr: u32,
}

/// A simulated debug probe with a target attached. See the [module docs](self).
#[derive(Debug, Clone)]
pub struct SimTarget {
    connected: Option<Wire>,
    clock_hz: u32,
    reset_asserted: bool,
    ctrl_stat: u32,
    select: u32,
    csw: u32,
    tar: u32,
    memory: BTreeMap<u32, u32>,
    core: SimCore,
    /// Raw bit sequences sent with [`Probe::swj_sequence`], in order.
    pub sequences: Vec<(u16, Vec<u8>)>,
    /// Calls simulated by resuming the core, in order.
    pub calls: Vec<SimCall>,
    /// Value a simulated call returns in R0.
    pub call_result: u32,
    /// Number of system resets requested through AIRCR.
    pub resets: u32,
}

#[derive(Debug, Clone, Default)]
struct SimCore {
    control: u32,
    halted: bool,
    reset_seen: bool,
    regs: [u32; 21],
    dcrdr: u32,
    demcr: u32,
}

impl Default for SimTarget {
    fn default() -> Self {
        Self::new()
    }
}

impl SimTarget {
    /// A powered-down target with empty memory.
    pub fn new() -> Self {
        Self {
            connected: None,
            clock_hz: 1_000_000,
            reset_asserted: false,
            ctrl_stat: 0,
            select: 0,
            csw: 0,
            tar: 0,
            memory: BTreeMap::new(),
            core: SimCore::default(),
            sequences: Vec::new(),
            calls: Vec::new(),
            call_result: 0,
            resets: 0,
        }
    }

    /// Reads a word of simulated memory directly, bypassing the debug port.
    pub fn peek(&self, address: u32) -> u32 {
        self.memory.get(&address).copied().unwrap_or(0)
    }

    /// Writes a word of simulated memory directly, bypassing the debug port.
    pub fn poke(&mut self, address: u32, value: u32) {
        self.memory.insert(address, value);
    }

    /// Whether the simulated core is halted.
    pub fn is_halted(&self) -> bool {
        self.core.halted
    }

    fn dp_read(&mut self, address: u8, last_ap_read: u32) -> u32 {
        match address {
            0x0 => SIM_DPIDR,
            0x4 => {
                // Mirror each power-up request into its acknowledge, one bit above it.
                let acks = (self.ctrl_stat & (CTRL_CDBGPWRUPREQ | CTRL_CSYSPWRUPREQ)) << 1;
                self.ctrl_stat | acks
            }
            0xC => last_ap_read,
            _ => 0,
        }
    }

    fn dp_write(&mut self, address: u8, value: u32) {
        match address {
            0x0 => {
                let mut clear = 0;
                if value & ABORT_STKCMPCLR != 0 {
                    clear |= CTRL_STICKYCMP;
                }
                if value & ABORT_STKERRCLR != 0 {
                    clear |= CTRL_STICKYERR;
                }
                if value & ABORT_WDERRCLR != 0 {
                    clear |= CTRL_WDATAERR;
                }
                if value & ABORT_ORUNERRCLR != 0 {
                    clear |= CTRL_STICKYORUN;
                }
                self.ctrl_stat &= !clear;
            }
            0x4 => {
                let sticky = CTRL_STICKYERR | CTRL_STICKYCMP | CTRL_STICKYORUN | CTRL_WDATAERR;
                self.ctrl_stat = (value & !sticky) | (self.ctrl_stat & sticky);
            }
            0x8 => self.select = value,
            _ => {}
        }
    }

    /// Runs one AP access; `Err` carries the acknowledge to report.
    fn ap_access(&mut self, address: u8, access: Access) -> std::result::Result<u32, Ack> {
        if self.ctrl_stat & CTRL_STICKYERR != 0 {
            return Err(Ack::Fault);
        }
        let powered = CTRL_CDBGPWRUPREQ | CTRL_CSYSPWRUPREQ;
        if self.ctrl_stat & powered != powered {
            return self.fault();
        }
        let apsel = self.select >> 24;
        let register = (self.select & 0xF0) as u8 | address;
        if apsel != 0 {
            return Ok(0);
        }
        match (register, access) {
            (0x00, Access::Read) => Ok(self.csw),
            (0x00, Access::Write(v)) => {
                self.csw = v;
                Ok(0)
            }
            (0x04, Access::Read) => Ok(self.tar),
            (0x04, Access::Write(v)) => {
                self.tar = v;
                Ok(0)
            }
            (0x0C, access) => self.drw(access),
            (0xF8, Access::Read) => Ok(0xE00F_F003),
            (0xFC, Access::Read) => Ok(SIM_AP_IDR),
            (_, Access::Read) => Ok(0),
            (_, Access::Write(_)) => Ok(0),
        }
    }

    fn drw(&mut self, access: Access) -> std::result::Result<u32, Ack> {
        let size = self.csw & 0x7;
        if size != 0b010 || self.tar % 4 != 0 {
            return self.fault();
        }
        let address = self.tar;
        let value = match access {
            Access::Read => self.mem_read(address),
            Access::Write(v) => {
                self.mem_write(address, v);
                0
            }
        };
        if (self.csw >> 4) & 0x3 == 0b01 {
            // Auto-increment only carries within a 1 KiB block, like typical MEM-APs.
            self.tar = (address & !0x3FF) | (address.wrapping_add(4) & 0x3FF);
        }
        Ok(value)
    }

    fn fault(&mut self) -> std::result::Result<u32, Ack> {
        self.ctrl_stat |= CTRL_STICKYERR;
        Err(Ack::Fault)
    }

    fn mem_read(&mut self, address: u32) -> u32 {
        match address {
            scs::DHCSR => {
                let mut v = self.core.control | cortex_m::DHCSR_S_REGRDY;
                if self.core.halted {
                    v |= cortex_m::DHCSR_S_HALT;
                }
                if std::mem::take(&mut self.core.reset_seen) {
                    v |= cortex_m::DHCSR_S_RESET_ST;
                }
                v
            }
            scs::DCRDR => self.core.dcrdr,
            scs::DEMCR => self.core.demcr,
            scs::CPUID => SIM_CPUID,
            scs::AIRCR => 0xFA05_0000,
            _ => self.peek(address),
        }
    }

    fn mem_write(&mut self, address: u32, value: u32) {
        match address {
            scs::DHCSR => self.write_dhcsr(value),
            scs::DCRSR => {
                let selector = (value & 0x7F) as usize;
                if selector < self.core.regs.len() {
                    if value & cortex_m::DCRSR_REGWNR != 0 {
                        self.core.regs[selector] = self.core.dcrdr;
                    } else {
                        self.core.dcrdr = self.core.regs[selector];
                    }
                }
            }
            scs::DCRDR => self.core.dcrdr = value,
            scs::DEMCR => self.core.demcr = value,
            scs::AIRCR => {
                if value >> 16 == 0x05FA && value & cortex_m::AIRCR_SYSRESETREQ != 0 {
                    self.system_reset();
                }
            }
            _ => self.poke(address, value),
        }
    }

    fn write_dhcsr(&mut self, value: u32) {
        if value >> 16 != 0xA05F {
            return;
        }
        let was_halted = self.core.halted;
        self.core.control = value & 0xF;
        let debugen = value & cortex_m::DHCSR_C_DEBUGEN != 0;
        let halt = value & cortex_m::DHCSR_C_HALT != 0;
        let step = value & cortex_m::DHCSR_C_STEP != 0;
        if !debugen {
            self.core.halted = false;
        } else if halt {
            self.core.halted = true;
        } else if was_halted && step {
            self.core.regs[15] = self.core.regs[15].wrapping_add(2);
        } else if was_halted {
            let mut regs = [0; 16];
            regs.copy_from_slice(&self.core.regs[..16]);
            self.calls.push(SimCall {
                regs,
                xpsr: self.core.regs[16],
            });
            self.core.regs[0] = self.call_result;
            self.core.regs[15] = self.core.regs[14] & !1;
        }
    }

    fn system_reset(&mut self) {
        self.resets += 1;
        self.core.regs = [0; 21];
        self.core.regs[13] = self.peek(0x0);
        self.core.regs[15] = self.peek(0x4) & !1;
        self.core.regs[16] = 1 << 24;
        self.core.reset_seen = true;
        let debugen = self.core.control & cortex_m::DHCSR_C_DEBUGEN != 0;
        self.core.halted = debugen && self.core.demcr & cortex_m::DEMCR_VC_CORERESET != 0;
        if self.core.halted {
            self.core.control |= cortex_m::DHCSR_C_HALT;
        } else {
            self.core.control &= !cortex_m::DHCSR_C_HALT;
        }
    }
}

impl Probe for SimTarget {
    fn info(&mut self) -> Result<ProbeInfo> {
        Ok(ProbeInfo {
            firmware: FirmwareVersion {
                major: 0,
                minor: 1,
                patch: 0,
            },
            capabilities: Capabilities::SWD | Capabilities::VOLTAGE_SENSE,
            max_frame_len: 256,
        })
    }

    fn set_clock(&mut self, hz: u32) -> Result<u32> {
        self.clock_hz = hz.clamp(1_000, 50_000_000);
        Ok(self.clock_hz)
    }

    fn connect(&mut self, wire: Wire) -> Result<()> {
        match wire {
            Wire::Swd => {
                self.connected = Some(wire);
                Ok(())
            }
            Wire::Jtag => Err(Error::ProbeStatus(Status::Unsupported)),
        }
    }

    fn disconnect(&mut self) -> Result<()> {
        self.connected = None;
        Ok(())
    }

    fn swj_sequence(&mut self, bit_count: u16, bits: &[u8]) -> Result<()> {
        if self.connected.is_none() {
            return Err(Error::ProbeStatus(Status::NotConnected));
        }
        self.sequences.push((bit_count, bits.to_vec()));
        Ok(())
    }

    fn transfer(&mut self, ops: &[TransferOp], reads: &mut Vec<u32>) -> Result<()> {
        if self.connected.is_none() {
            return Err(Error::ProbeStatus(Status::NotConnected));
        }
        let mut last_ap_read = 0;
        for (i, op) in ops.iter().enumerate() {
            let value = match (op.port, op.access) {
                (Port::Dp, Access::Read) => Ok(self.dp_read(op.address, last_ap_read)),
                (Port::Dp, Access::Write(v)) => {
                    self.dp_write(op.address, v);
                    Ok(0)
                }
                (Port::Ap, access) => self.ap_access(op.address, access),
            };
            match value {
                Ok(v) => {
                    if op.is_read() {
                        if op.port == Port::Ap {
                            last_ap_read = v;
                        }
                        reads.push(v);
                    }
                }
                Err(ack) => {
                    return Err(Error::Ack {
                        ack,
                        completed: i,
                        requested: ops.len(),
                    });
                }
            }
        }
        Ok(())
    }

    fn set_reset(&mut self, asserted: bool) -> Result<()> {
        if self.reset_asserted && !asserted {
            self.system_reset();
        }
        self.reset_asserted = asserted;
        Ok(())
    }

    fn target_voltage(&mut self) -> Result<u16> {
        Ok(3300)
    }
}

/// A [`Transport`] that serves each request frame with an inner [`Probe`], the way probe
/// firmware would.
#[derive(Debug)]
pub struct FrameLoopback<P> {
    probe: P,
    exchanges: usize,
}

impl<P: Probe> FrameLoopback<P> {
    /// Wraps a probe.
    pub fn new(probe: P) -> Self {
        Self {
            probe,
            exchanges: 0,
        }
    }

    /// The inner probe.
    pub fn probe(&mut self) -> &mut P {
        &mut self.probe
    }

    /// Number of frames exchanged so far.
    pub fn exchanges(&self) -> usize {
        self.exchanges
    }

    fn serve(&mut self, request: Request<'_>) -> Response<'static> {
        let status = |e: Error| match e {
            Error::ProbeStatus(status) => status,
            _ => Status::Internal,
        };
        let result = match request {
            Request::Info => self.probe.info().map(Response::Info),
            Request::SetClock { hz } => self.probe.set_clock(hz).map(|hz| Response::Clock { hz }),
            Request::Connect { wire } => self.probe.connect(wire).map(|()| Response::Done),
            Request::Disconnect => self.probe.disconnect().map(|()| Response::Done),
            Request::SwjSequence { bit_count, bits } => self
                .probe
                .swj_sequence(bit_count, bits)
                .map(|()| Response::Done),
            Request::SetReset { asserted } => {
                self.probe.set_reset(asserted).map(|()| Response::Done)
            }
            Request::ReadVoltage => self
                .probe
                .target_voltage()
                .map(|millivolts| Response::Voltage { millivolts }),
            // Transfers are answered by the caller, which owns the read buffer.
            Request::Transfer(_) => unreachable!("transfers are served by exchange"),
        };
        result.unwrap_or_else(|e| Response::Failed(status(e)))
    }
}

impl<P: Probe> Transport for FrameLoopback<P> {
    fn exchange(&mut self, request: &[u8], response: &mut [u8]) -> Result<usize> {
        self.exchanges += 1;
        let (tag, request) = match Request::decode(request) {
            Ok(decoded) => decoded,
            Err(_) => {
                let n = Response::Failed(Status::Malformed).encode(Command::Info, 0, response)?;
                return Ok(n);
            }
        };
        let command = request.command();
        let mut reads = Vec::new();
        let answer = match request {
            Request::Transfer(ops) => {
                let ops: Vec<TransferOp> = ops.iter().collect();
                let (completed, ack) = match self.probe.transfer(&ops, &mut reads) {
                    Ok(()) => (ops.len(), Ack::Ok),
                    Err(Error::Ack { ack, completed, .. }) => (completed, ack),
                    Err(Error::ProbeStatus(status)) => {
                        let n = Response::Failed(status).encode(command, tag, response)?;
                        return Ok(n);
                    }
                    Err(_) => {
                        let n =
                            Response::Failed(Status::Internal).encode(command, tag, response)?;
                        return Ok(n);
                    }
                };
                let completed =
                    u16::try_from(completed).map_err(|_| dbg_proto::Error::PayloadTooLong)?;
                Response::Transfer(TransferResult {
                    completed,
                    ack,
                    reads: ReadValues::List(&reads),
                })
            }
            other => self.serve(other),
        };
        Ok(answer.encode(command, tag, response)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected() -> SimTarget {
        let mut sim = SimTarget::new();
        sim.connect(Wire::Swd).unwrap();
        sim
    }

    #[test]
    fn power_up_requests_are_acknowledged() {
        let mut sim = connected();
        let mut reads = Vec::new();
        sim.transfer(
            &[
                TransferOp::dp_write(0x4, CTRL_CDBGPWRUPREQ | CTRL_CSYSPWRUPREQ),
                TransferOp::dp_read(0x4),
            ],
            &mut reads,
        )
        .unwrap();
        assert_eq!(reads, [0xF000_0000]);
    }

    #[test]
    fn ap_access_before_power_up_faults_until_aborted() {
        let mut sim = connected();
        let err = sim
            .transfer(&[TransferOp::ap_read(0xC)], &mut Vec::new())
            .unwrap_err();
        assert!(matches!(
            err,
            Error::Ack {
                ack: Ack::Fault,
                completed: 0,
                ..
            }
        ));
        let ops = [
            TransferOp::dp_write(0x4, CTRL_CDBGPWRUPREQ | CTRL_CSYSPWRUPREQ),
            TransferOp::ap_read(0x0),
        ];
        assert!(
            sim.transfer(&ops, &mut Vec::new()).is_err(),
            "sticky error must persist"
        );
        sim.transfer(
            &[TransferOp::dp_write(0x0, ABORT_STKERRCLR)],
            &mut Vec::new(),
        )
        .unwrap();
        sim.transfer(&ops, &mut Vec::new()).unwrap();
    }

    #[test]
    fn tar_auto_increment_wraps_within_1kib() {
        let mut sim = connected();
        let ops = [
            TransferOp::dp_write(0x4, CTRL_CDBGPWRUPREQ | CTRL_CSYSPWRUPREQ),
            TransferOp::ap_write(0x0, 0x12),
            TransferOp::ap_write(0x4, 0x2000_03FC),
            TransferOp::ap_write(0xC, 1),
            TransferOp::ap_write(0xC, 2),
        ];
        sim.transfer(&ops, &mut Vec::new()).unwrap();
        assert_eq!(sim.peek(0x2000_03FC), 1);
        assert_eq!(sim.peek(0x2000_0000), 2);
        assert_eq!(sim.peek(0x2000_0400), 0);
    }
}
