//! Debug port access, `SELECT` banking and access-port addressing.

use std::time::{Duration, Instant};

use dseg_proto::{Access, Port, TransferOp, Wire};

use crate::{Error, Probe, Result};

/// A debug-port register: its address `A[3:2]` and the `DPBANKSEL` value that selects it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DpRegister {
    /// Address within the debug port: `0x0`, `0x4`, `0x8` or `0xC`.
    pub address: u8,
    /// `SELECT.DPBANKSEL` value for banked registers.
    pub bank: u8,
}

impl DpRegister {
    /// Identification register (read).
    pub const DPIDR: Self = Self {
        address: 0x0,
        bank: 0,
    };
    /// Abort and sticky-flag clear register (write).
    pub const ABORT: Self = Self {
        address: 0x0,
        bank: 0,
    };
    /// Control and status.
    pub const CTRL_STAT: Self = Self {
        address: 0x4,
        bank: 0,
    };
    /// Data link control (DPv1 and later).
    pub const DLCR: Self = Self {
        address: 0x4,
        bank: 1,
    };
    /// Target identification (DPv2 and later).
    pub const TARGETID: Self = Self {
        address: 0x4,
        bank: 2,
    };
    /// Data link protocol identification (DPv2 and later).
    pub const DLPIDR: Self = Self {
        address: 0x4,
        bank: 3,
    };
    /// Event status (DPv2 and later).
    pub const EVENTSTAT: Self = Self {
        address: 0x4,
        bank: 4,
    };
    /// Upper 32 bits of the access-port address (DPv3, ADIv6).
    pub const SELECT1: Self = Self {
        address: 0x4,
        bank: 5,
    };
    /// Access-port and debug-port bank selection.
    pub const SELECT: Self = Self {
        address: 0x8,
        bank: 0,
    };
    /// Read buffer: the result of the last access-port read.
    pub const RDBUFF: Self = Self {
        address: 0xC,
        bank: 0,
    };

    /// Whether `SELECT.DPBANKSEL` chooses which register the address reaches.
    fn is_banked(self) -> bool {
        matches!(self.address, 0x0 | 0x4)
    }
}

/// Contents of the `DPIDR` register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DpIdr(pub u32);

impl DpIdr {
    /// Debug port architecture version: 0 to 3 (3 is ADIv6).
    pub fn version(self) -> u8 {
        ((self.0 >> 12) & 0xF) as u8
    }

    /// JEP106 code of the designer, continuation code in bits 10:7.
    pub fn designer(self) -> u16 {
        ((self.0 >> 1) & 0x7FF) as u16
    }

    /// Part number.
    pub fn part_number(self) -> u8 {
        ((self.0 >> 20) & 0xFF) as u8
    }

    /// Revision.
    pub fn revision(self) -> u8 {
        (self.0 >> 28) as u8
    }

    /// Whether the debug port implements only the minimal debug port features.
    pub fn is_minimal(self) -> bool {
        self.0 & (1 << 16) != 0
    }
}

/// Where an access port is found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApAddress {
    /// ADIv5: the access port's `APSEL` number.
    V1(u8),
    /// ADIv6: the access port's base address, 4 KiB aligned.
    V2(u64),
}

/// One access-port register operation for [`DebugPort::transfer_ap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ApOp {
    /// Register offset within the access port.
    pub offset: u16,
    /// Read, or write with a value.
    pub access: Access,
}

impl ApOp {
    /// Reads the register at `offset`.
    pub const fn read(offset: u16) -> Self {
        Self {
            offset,
            access: Access::Read,
        }
    }

    /// Writes `value` to the register at `offset`.
    pub const fn write(offset: u16, value: u32) -> Self {
        Self {
            offset,
            access: Access::Write(value),
        }
    }
}

const CTRL_CSYSPWRUPACK: u32 = 1 << 31;
const CTRL_CSYSPWRUPREQ: u32 = 1 << 30;
const CTRL_CDBGPWRUPACK: u32 = 1 << 29;
const CTRL_CDBGPWRUPREQ: u32 = 1 << 28;

/// `ABORT` value that clears every sticky flag without aborting the current transaction.
const ABORT_CLEAR_STICKY: u32 = 0x1E;

/// At least 50 clock cycles with SWDIO high.
const LINE_RESET: [u8; 7] = [0xFF; 7];
const LINE_RESET_BITS: u16 = 51;

/// The 16-bit JTAG-to-SWD select sequence `0xE79E`, least significant bit first.
const JTAG_TO_SWD: [u8; 2] = [0x9E, 0xE7];

/// The ADIv5.2 dormant-to-SWD sequence, least significant bit first: 8 cycles high, the
/// 128-bit selection alert, 4 cycles low, the SWD activation code `0x1A`, then 12 cycles
/// high. A line reset must follow.
const DORMANT_TO_SWD: [u8; 20] = [
    0xFF, 0x92, 0xF3, 0x09, 0x62, 0x95, 0x2D, 0x85, 0x86, 0xE9, 0xAF, 0xDD, 0xE3, 0xA2, 0x0E, 0xBC,
    0x19, 0xA0, 0xF1, 0xFF,
];

/// A debug port reached through a [`Probe`].
///
/// The debug port caches `SELECT` and `SELECT1` so that consecutive accesses to the same
/// register bank cost no extra transfers.
#[derive(Debug)]
pub struct DebugPort<P> {
    probe: P,
    idr: Option<DpIdr>,
    select: Option<u32>,
    select1: Option<u32>,
}

impl<P: Probe> DebugPort<P> {
    /// Wraps a probe. Call [`connect_swd`](Self::connect_swd) before anything else.
    pub fn new(probe: P) -> Self {
        Self {
            probe,
            idr: None,
            select: None,
            select1: None,
        }
    }

    /// The probe.
    pub fn probe(&mut self) -> &mut P {
        &mut self.probe
    }

    /// Returns the probe.
    pub fn into_probe(self) -> P {
        self.probe
    }

    /// `DPIDR` read by the last successful [`connect_swd`](Self::connect_swd).
    pub fn idr(&self) -> Option<DpIdr> {
        self.idr
    }

    /// Selects SWD, sends the line reset and JTAG-to-SWD sequences, reads `DPIDR` and
    /// clears the sticky error flags.
    ///
    /// Targets that start in the dormant state need the selection-alert sequence first,
    /// which this does not send yet.
    pub fn connect_swd(&mut self) -> Result<DpIdr> {
        self.idr = None;
        self.select = None;
        self.select1 = None;
        self.probe.connect(Wire::Swd)?;
        self.probe.swj_sequence(LINE_RESET_BITS, &LINE_RESET)?;
        self.probe.swj_sequence(16, &JTAG_TO_SWD)?;
        self.probe.swj_sequence(LINE_RESET_BITS, &LINE_RESET)?;
        self.probe.swj_sequence(8, &[0x00])?;
        // The first transfer after a line reset must read DPIDR.
        let mut reads = Vec::with_capacity(1);
        self.probe
            .transfer(&[TransferOp::dp_read(0x0)], &mut reads)?;
        let idr = DpIdr(first(&reads)?);
        self.write_dp(DpRegister::ABORT, ABORT_CLEAR_STICKY)?;
        self.set_select(0)?;
        self.idr = Some(idr);
        Ok(idr)
    }

    /// Sends the dormant-to-SWD wake-up sequence, for debug ports that start in, or were
    /// left in, the dormant state (SWJ-DPv2, such as the RP2040's), then a line reset.
    /// `DPIDR` must be read (or `TARGETSEL` written) next.
    pub fn wake_from_dormant(&mut self) -> Result<()> {
        self.select = None;
        self.select1 = None;
        self.probe.connect(Wire::Swd)?;
        self.probe
            .swj_sequence(8 * DORMANT_TO_SWD.len() as u16, &DORMANT_TO_SWD)?;
        self.probe.swj_sequence(LINE_RESET_BITS, &LINE_RESET)?;
        self.probe.swj_sequence(8, &[0x00])
    }

    /// Selects one debug port on a multi-drop SWD bus (DPv2): a line reset, a write of
    /// `targetsel` to `TARGETSEL`, then the `DPIDR` read the protocol requires. The write is
    /// never acknowledged, by design, so it goes through [`Probe::write_targetsel`], which
    /// drives the data phase regardless. Clears the sticky error flags of the selected
    /// port.
    pub fn select_multidrop(&mut self, targetsel: u32) -> Result<DpIdr> {
        self.select = None;
        self.select1 = None;
        self.probe.swj_sequence(LINE_RESET_BITS, &LINE_RESET)?;
        self.probe.swj_sequence(8, &[0x00])?;
        self.probe.write_targetsel(targetsel)?;
        let mut reads = Vec::with_capacity(1);
        self.probe
            .transfer(&[TransferOp::dp_read(0x0)], &mut reads)?;
        let idr = DpIdr(first(&reads)?);
        self.write_dp(DpRegister::ABORT, ABORT_CLEAR_STICKY)?;
        self.set_select(0)?;
        self.idr = Some(idr);
        Ok(idr)
    }

    /// Reads a debug-port register, switching `DPBANKSEL` if needed.
    pub fn read_dp(&mut self, reg: DpRegister) -> Result<u32> {
        if reg.is_banked() {
            self.set_dp_bank(reg.bank)?;
        }
        let mut reads = Vec::with_capacity(1);
        self.probe
            .transfer(&[TransferOp::dp_read(reg.address)], &mut reads)?;
        first(&reads)
    }

    /// Writes a debug-port register, switching `DPBANKSEL` if needed.
    pub fn write_dp(&mut self, reg: DpRegister, value: u32) -> Result<()> {
        if reg == DpRegister::SELECT {
            self.select = None;
            self.probe
                .transfer(&[TransferOp::dp_write(0x8, value)], &mut Vec::new())?;
            self.select = Some(value);
            return Ok(());
        }
        // Writes to address 0x0 always reach ABORT, whatever the bank.
        if reg.address == 0x4 {
            self.set_dp_bank(reg.bank)?;
        }
        self.probe
            .transfer(&[TransferOp::dp_write(reg.address, value)], &mut Vec::new())
    }

    /// Requests debug and system power and waits for both acknowledges.
    pub fn power_up(&mut self, timeout: Duration) -> Result<()> {
        const ACKS: u32 = CTRL_CDBGPWRUPACK | CTRL_CSYSPWRUPACK;
        self.write_dp(DpRegister::CTRL_STAT, CTRL_CDBGPWRUPREQ | CTRL_CSYSPWRUPREQ)?;
        let start = Instant::now();
        loop {
            if self.read_dp(DpRegister::CTRL_STAT)? & ACKS == ACKS {
                return Ok(());
            }
            if start.elapsed() >= timeout {
                return Err(Error::Timeout("debug and system power-up acknowledge"));
            }
        }
    }

    /// Withdraws the debug and system power requests, so that the chip may turn its debug
    /// domain off again (an nRF52 otherwise keeps it on and draws extra current). Access-port
    /// transfers fail until [`power_up`](Self::power_up) is called again.
    pub fn power_down(&mut self) -> Result<()> {
        self.write_dp(DpRegister::CTRL_STAT, 0)
    }

    /// Clears the sticky error flags, which make every access-port transfer fail once set.
    pub fn clear_sticky_errors(&mut self) -> Result<()> {
        self.write_dp(DpRegister::ABORT, ABORT_CLEAR_STICKY)
    }

    /// Reads an access-port register.
    pub fn read_ap(&mut self, ap: ApAddress, offset: u16) -> Result<u32> {
        let mut reads = Vec::with_capacity(1);
        self.transfer_ap(ap, &[ApOp::read(offset)], &mut reads)?;
        first(&reads)
    }

    /// Writes an access-port register.
    pub fn write_ap(&mut self, ap: ApAddress, offset: u16, value: u32) -> Result<()> {
        self.transfer_ap(ap, &[ApOp::write(offset, value)], &mut Vec::new())
    }

    /// Runs access-port operations in one batch, appending the values read to `reads`.
    ///
    /// All offsets must lie in the same 16-byte register bank, which needs one `SELECT`.
    pub fn transfer_ap(&mut self, ap: ApAddress, ops: &[ApOp], reads: &mut Vec<u32>) -> Result<()> {
        let Some(first_op) = ops.first() else {
            return Ok(());
        };
        let bank = first_op.offset & !0xF;
        for op in ops {
            if op.offset % 4 != 0 {
                return Err(Error::Unaligned {
                    address: u64::from(op.offset),
                    align: 4,
                });
            }
            if op.offset & !0xF != bank {
                return Err(Error::InvalidArgument(
                    "access-port operations in one batch must share a 16-byte register bank",
                ));
            }
        }
        self.select_ap(ap, first_op.offset)?;
        let raw: Vec<TransferOp> = ops
            .iter()
            .map(|op| TransferOp {
                port: Port::Ap,
                address: (op.offset & 0xC) as u8,
                access: op.access,
            })
            .collect();
        self.probe.transfer(&raw, reads)
    }

    /// Runs raw transfers. `SELECT` is treated as unknown afterwards.
    pub fn transfer_raw(&mut self, ops: &[TransferOp], reads: &mut Vec<u32>) -> Result<()> {
        self.select = None;
        self.select1 = None;
        self.probe.transfer(ops, reads)
    }

    fn set_select(&mut self, value: u32) -> Result<()> {
        if self.select == Some(value) {
            return Ok(());
        }
        self.write_dp(DpRegister::SELECT, value)
    }

    fn set_dp_bank(&mut self, bank: u8) -> Result<()> {
        let ap_bits = self.select.unwrap_or(0) & !0xF;
        self.set_select(ap_bits | u32::from(bank & 0xF))
    }

    /// Points `SELECT` (and for ADIv6 `SELECT1`) at the bank holding `offset` of `ap`.
    fn select_ap(&mut self, ap: ApAddress, offset: u16) -> Result<()> {
        let dp_bank = self.select.map_or(0, |s| s & 0xF);
        match ap {
            ApAddress::V1(apsel) => {
                if offset > 0xFC {
                    return Err(Error::InvalidArgument(
                        "ADIv5 access-port offsets end at 0xFC",
                    ));
                }
                self.set_select((u32::from(apsel) << 24) | (u32::from(offset) & 0xF0) | dp_bank)
            }
            ApAddress::V2(base) => {
                if offset > 0xFFC {
                    return Err(Error::InvalidArgument(
                        "ADIv6 access-port offsets end at 0xFFC",
                    ));
                }
                if base % 0x1000 != 0 {
                    return Err(Error::InvalidArgument(
                        "ADIv6 access-port bases are 4 KiB aligned",
                    ));
                }
                let address = base
                    .checked_add(u64::from(offset))
                    .ok_or(Error::AddressOutOfRange(base))?;
                let high = (address >> 32) as u32;
                if self.select1 != Some(high) {
                    self.select1 = None;
                    self.write_dp(DpRegister::SELECT1, high)?;
                    self.select1 = Some(high);
                }
                self.set_select(((address as u32) & !0xF) | dp_bank)
            }
        }
    }
}

fn first(reads: &[u32]) -> Result<u32> {
    reads.first().copied().ok_or(Error::UnexpectedResponse {
        what: "a read with no value",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{SIM_AP_IDR, SIM_DPIDR, SimTarget};
    use dseg_proto::ProbeInfo;

    fn connected() -> DebugPort<SimTarget> {
        let mut dp = DebugPort::new(SimTarget::new());
        dp.connect_swd().unwrap();
        dp.power_up(Duration::from_millis(100)).unwrap();
        dp
    }

    #[test]
    fn connect_sends_the_switch_sequence_and_reads_dpidr() {
        let mut dp = DebugPort::new(SimTarget::new());
        let idr = dp.connect_swd().unwrap();
        assert_eq!(idr, DpIdr(SIM_DPIDR));
        assert_eq!(idr.version(), 1);
        assert_eq!(idr.designer(), 0x23B);
        assert_eq!(idr.part_number(), 0xBA);
        let sequences: Vec<u16> = dp.probe().sequences.iter().map(|(bits, _)| *bits).collect();
        assert_eq!(sequences, [51, 16, 51, 8]);
        assert_eq!(dp.probe().sequences[1].1, [0x9E, 0xE7]);
    }

    #[test]
    fn ap_registers_are_reached_through_select() {
        let mut dp = connected();
        assert_eq!(dp.read_ap(ApAddress::V1(0), 0xFC).unwrap(), SIM_AP_IDR);
        assert_eq!(
            dp.read_ap(ApAddress::V1(1), 0xFC).unwrap(),
            0,
            "no AP at APSEL 1"
        );
        dp.write_ap(ApAddress::V1(0), 0x04, 0x2000_0000).unwrap();
        assert_eq!(dp.read_ap(ApAddress::V1(0), 0x04).unwrap(), 0x2000_0000);
    }

    #[test]
    fn batches_must_stay_in_one_bank() {
        let mut dp = connected();
        let ops = [ApOp::read(0x0C), ApOp::read(0xFC)];
        let err = dp
            .transfer_ap(ApAddress::V1(0), &ops, &mut Vec::new())
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
    }

    /// Records every transfer and answers reads with zero.
    #[derive(Default)]
    struct Recorder {
        ops: Vec<TransferOp>,
    }

    impl Probe for Recorder {
        fn info(&mut self) -> Result<ProbeInfo> {
            Err(Error::InvalidArgument("not simulated"))
        }
        fn set_clock(&mut self, hz: u32) -> Result<u32> {
            Ok(hz)
        }
        fn connect(&mut self, _: Wire) -> Result<()> {
            Ok(())
        }
        fn disconnect(&mut self) -> Result<()> {
            Ok(())
        }
        fn swj_sequence(&mut self, _: u16, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn transfer(&mut self, ops: &[TransferOp], reads: &mut Vec<u32>) -> Result<()> {
            self.ops.extend_from_slice(ops);
            reads.extend(ops.iter().filter(|op| op.is_read()).map(|_| 0));
            Ok(())
        }
        fn set_reset(&mut self, _: bool) -> Result<()> {
            Ok(())
        }
        fn target_voltage(&mut self) -> Result<u16> {
            Ok(0)
        }
    }

    #[test]
    fn adiv6_addresses_program_select1_and_select_once() {
        let mut dp = DebugPort::new(Recorder::default());
        let ap = ApAddress::V2(0x1_0000_2000);
        dp.read_ap(ap, 0xD04).unwrap();
        dp.read_ap(ap, 0xD0C).unwrap();
        assert_eq!(
            dp.probe().ops,
            [
                TransferOp::dp_write(0x8, 0x5),
                TransferOp::dp_write(0x4, 0x1),
                TransferOp::dp_write(0x8, 0x2D00),
                TransferOp::ap_read(0x4),
                TransferOp::ap_read(0xC),
            ]
        );
    }

    #[test]
    fn select_is_cached_across_accesses() {
        let mut dp = DebugPort::new(Recorder::default());
        dp.read_ap(ApAddress::V1(2), 0x00).unwrap();
        dp.read_ap(ApAddress::V1(2), 0x04).unwrap();
        dp.read_ap(ApAddress::V1(2), 0xFC).unwrap();
        assert_eq!(
            dp.probe().ops,
            [
                TransferOp::dp_write(0x8, 0x0200_0000),
                TransferOp::ap_read(0x0),
                TransferOp::ap_read(0x4),
                TransferOp::dp_write(0x8, 0x0200_00F0),
                TransferOp::ap_read(0xC),
            ]
        );
    }
}
