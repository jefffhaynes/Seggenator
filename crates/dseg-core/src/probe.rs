//! The probe abstraction and its implementation over the wire protocol.

use dseg_proto::{
    HEADER_LEN, ProbeInfo, Request, Response, TransferOp, TransferOps, TransferResult, Wire,
};

use crate::jtag::JtagRun;
use crate::{Error, Result};

/// Operations every debug probe provides.
///
/// Reads in a [`transfer`](Probe::transfer) batch return the value of the register they
/// name: the probe, not the host, deals with the SWD posted-read pipeline and with retrying
/// transfers the target answers with WAIT.
pub trait Probe {
    /// Firmware version, capabilities and frame limit.
    fn info(&mut self) -> Result<ProbeInfo>;

    /// Sets the SWD/JTAG clock and returns the clock the probe actually uses.
    fn set_clock(&mut self, hz: u32) -> Result<u32>;

    /// Drives the debug pins and selects the wire protocol.
    fn connect(&mut self, wire: Wire) -> Result<()>;

    /// Releases the debug pins.
    fn disconnect(&mut self) -> Result<()>;

    /// Clocks out `bit_count` bits on SWDIO/TMS, least significant bit of `bits[0]` first.
    fn swj_sequence(&mut self, bit_count: u16, bits: &[u8]) -> Result<()>;

    /// Runs `ops` in order, appending each value read to `reads`.
    ///
    /// Stops at the first operation not acknowledged with OK and returns [`Error::Ack`];
    /// `reads` then holds the values of the reads that completed before it.
    fn transfer(&mut self, ops: &[TransferOp], reads: &mut Vec<u32>) -> Result<()>;

    /// Writes `TARGETSEL` (DP address `0xC`) to select one debug port on a multi-drop SWD
    /// bus (ADIv5.2, DPv2).
    ///
    /// No target drives the acknowledge of a `TARGETSEL` write, so the host must ignore
    /// the acknowledge phase and still drive the data phase. A probe that treats a missing
    /// acknowledge as a protocol error and backs off instead (as the CMSIS-DAP reference
    /// firmware does in `DAP_Transfer`) never delivers the value, and must override this
    /// with a raw bit sequence.
    ///
    /// The default sends an ordinary DP write and ignores its acknowledge, which is right
    /// for probes whose firmware special-cases `TARGETSEL`.
    fn write_targetsel(&mut self, targetsel: u32) -> Result<()> {
        match self.transfer(&[TransferOp::dp_write(0xC, targetsel)], &mut Vec::new()) {
            Ok(()) | Err(Error::Ack { .. }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Drives the target reset line (`true`) or releases it (`false`).
    fn set_reset(&mut self, asserted: bool) -> Result<()>;

    /// Target reference voltage in millivolts.
    fn target_voltage(&mut self) -> Result<u16>;

    /// Product, protocol and firmware details for people, beyond what
    /// [`info`](Probe::info) reports. Probes that know nothing more return the default.
    fn details(&mut self) -> ProbeDetails {
        ProbeDetails::default()
    }

    /// Clocks raw JTAG cycles: each run holds TMS at one level for its cycles and drives
    /// TDI from its bits. Returns one entry per run, in order: TDO as sampled in each of
    /// the run's cycles (packed least significant bit first) when the run captures it,
    /// and an empty vector when it does not.
    ///
    /// The probe must be connected with [`Wire::Jtag`]. [`crate::jtag`] builds scans and
    /// chain discovery on this. Probes that cannot clock raw JTAG, such as the ST-LINK,
    /// keep the default, which returns [`Error::Unsupported`].
    fn jtag_sequence(&mut self, runs: &[JtagRun]) -> Result<Vec<Vec<u8>>> {
        let _ = runs;
        Err(Error::Unsupported("raw JTAG through this probe"))
    }
}

/// Free-text details of a probe, from [`Probe::details`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProbeDetails {
    /// Wire protocol and version, such as `CMSIS-DAP 2.1.0`.
    pub protocol: Option<String>,
    /// Probe firmware version as the probe writes it.
    pub firmware: Option<String>,
    /// Product name the probe reports.
    pub product: Option<String>,
    /// Serial number the probe reports.
    pub serial_number: Option<String>,
}

macro_rules! forward_probe {
    () => {
        fn info(&mut self) -> Result<ProbeInfo> {
            (**self).info()
        }
        fn set_clock(&mut self, hz: u32) -> Result<u32> {
            (**self).set_clock(hz)
        }
        fn connect(&mut self, wire: Wire) -> Result<()> {
            (**self).connect(wire)
        }
        fn disconnect(&mut self) -> Result<()> {
            (**self).disconnect()
        }
        fn swj_sequence(&mut self, bit_count: u16, bits: &[u8]) -> Result<()> {
            (**self).swj_sequence(bit_count, bits)
        }
        fn transfer(&mut self, ops: &[TransferOp], reads: &mut Vec<u32>) -> Result<()> {
            (**self).transfer(ops, reads)
        }
        fn write_targetsel(&mut self, targetsel: u32) -> Result<()> {
            (**self).write_targetsel(targetsel)
        }
        fn set_reset(&mut self, asserted: bool) -> Result<()> {
            (**self).set_reset(asserted)
        }
        fn target_voltage(&mut self) -> Result<u16> {
            (**self).target_voltage()
        }
        fn details(&mut self) -> ProbeDetails {
            (**self).details()
        }
        fn jtag_sequence(&mut self, runs: &[JtagRun]) -> Result<Vec<Vec<u8>>> {
            (**self).jtag_sequence(runs)
        }
    };
}

impl<P: Probe + ?Sized> Probe for &mut P {
    forward_probe!();
}

impl<P: Probe + ?Sized> Probe for Box<P> {
    forward_probe!();
}

/// Moves raw frames between the host and a probe.
pub trait Transport {
    /// Sends one request frame, receives the response frame into `response` and returns its
    /// length.
    fn exchange(&mut self, request: &[u8], response: &mut [u8]) -> Result<usize>;
}

impl<T: Transport + ?Sized> Transport for &mut T {
    fn exchange(&mut self, request: &[u8], response: &mut [u8]) -> Result<usize> {
        (**self).exchange(request, response)
    }
}

/// A [`Probe`] that speaks the `dseg-proto` wire protocol over a [`Transport`].
///
/// Transfer batches larger than one frame are split; the frame limit starts at
/// [`DEFAULT_FRAME_LEN`](Self::DEFAULT_FRAME_LEN) and follows the probe's answer to
/// [`info`](Probe::info).
#[derive(Debug)]
pub struct ProtocolProbe<T> {
    transport: T,
    tag: u16,
    frame_len: usize,
    tx: Vec<u8>,
    rx: Vec<u8>,
}

/// Smallest frame limit accepted from a probe: room for one operation and its result.
const MIN_FRAME_LEN: usize = 64;

/// Encoded size of a transfer batch's count field and of a transfer result's fixed fields.
const TRANSFER_REQUEST_FIXED: usize = HEADER_LEN + 2;
const TRANSFER_RESPONSE_FIXED: usize = HEADER_LEN + 5;

impl<T: Transport> ProtocolProbe<T> {
    /// Frame limit used until the probe reports its own.
    pub const DEFAULT_FRAME_LEN: usize = 512;

    /// Wraps a transport.
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            tag: 0,
            frame_len: Self::DEFAULT_FRAME_LEN,
            tx: vec![0; Self::DEFAULT_FRAME_LEN],
            rx: vec![0; Self::DEFAULT_FRAME_LEN],
        }
    }

    /// Returns the transport.
    pub fn into_inner(self) -> T {
        self.transport
    }

    fn set_frame_len(&mut self, len: usize) {
        self.frame_len = len.max(MIN_FRAME_LEN);
        self.tx.resize(self.frame_len, 0);
        self.rx.resize(self.frame_len, 0);
    }

    /// Sends `request`, checks that the answer belongs to it and hands the answer to `f`.
    fn call<R>(
        &mut self,
        request: Request<'_>,
        f: impl FnOnce(Response<'_>) -> Result<R>,
    ) -> Result<R> {
        self.tag = self.tag.wrapping_add(1);
        let n = request.encode(self.tag, &mut self.tx)?;
        let m = self.transport.exchange(&self.tx[..n], &mut self.rx)?;
        let received = self.rx.get(..m).ok_or(Error::UnexpectedResponse {
            what: "with a length larger than its buffer",
        })?;
        let (header, response) = Response::decode(received)?;
        if header.tag != self.tag {
            return Err(Error::UnexpectedResponse {
                what: "with a stale tag",
            });
        }
        if header.command != request.command() {
            return Err(Error::UnexpectedResponse {
                what: "a different command",
            });
        }
        if let Response::Failed(status) = response {
            return Err(Error::ProbeStatus(status));
        }
        f(response)
    }

    fn expect_done(response: Response<'_>) -> Result<()> {
        match response {
            Response::Done => Ok(()),
            _ => Err(Error::UnexpectedResponse {
                what: "with a payload where none belongs",
            }),
        }
    }

    /// Number of leading operations of `ops` that fit one request and one response frame.
    fn batch_len(&self, ops: &[TransferOp]) -> usize {
        let mut request = TRANSFER_REQUEST_FIXED;
        let mut response = TRANSFER_RESPONSE_FIXED;
        let mut count = 0;
        for op in ops {
            let (op_len, read_len) = if op.is_read() { (1, 4) } else { (5, 0) };
            if request + op_len > self.frame_len || response + read_len > self.frame_len {
                break;
            }
            request += op_len;
            response += read_len;
            count += 1;
        }
        count
    }
}

impl<T: Transport> Probe for ProtocolProbe<T> {
    fn info(&mut self) -> Result<ProbeInfo> {
        let info = self.call(Request::Info, |r| match r {
            Response::Info(info) => Ok(info),
            _ => Err(Error::UnexpectedResponse {
                what: "Info with the wrong payload",
            }),
        })?;
        self.set_frame_len(usize::from(info.max_frame_len));
        Ok(info)
    }

    fn set_clock(&mut self, hz: u32) -> Result<u32> {
        self.call(Request::SetClock { hz }, |r| match r {
            Response::Clock { hz } => Ok(hz),
            _ => Err(Error::UnexpectedResponse {
                what: "SetClock with the wrong payload",
            }),
        })
    }

    fn connect(&mut self, wire: Wire) -> Result<()> {
        self.call(Request::Connect { wire }, Self::expect_done)
    }

    fn disconnect(&mut self) -> Result<()> {
        self.call(Request::Disconnect, Self::expect_done)
    }

    fn swj_sequence(&mut self, bit_count: u16, bits: &[u8]) -> Result<()> {
        self.call(Request::SwjSequence { bit_count, bits }, Self::expect_done)
    }

    fn transfer(&mut self, ops: &[TransferOp], reads: &mut Vec<u32>) -> Result<()> {
        let mut done = 0;
        while done < ops.len() {
            let n = self.batch_len(&ops[done..]);
            let batch = &ops[done..done + n];
            let expected_reads = batch.iter().filter(|op| op.is_read()).count();
            let reads_before = reads.len();
            let result = self.call(Request::Transfer(TransferOps::List(batch)), |r| match r {
                Response::Transfer(TransferResult {
                    completed,
                    ack,
                    reads: values,
                }) => {
                    reads.extend(values.iter());
                    Ok((usize::from(completed), ack))
                }
                _ => Err(Error::UnexpectedResponse {
                    what: "Transfer with the wrong payload",
                }),
            })?;
            let (completed, ack) = result;
            if completed < n {
                return Err(Error::Ack {
                    ack,
                    completed: done + completed,
                    requested: ops.len(),
                });
            }
            if reads.len() - reads_before != expected_reads {
                return Err(Error::UnexpectedResponse {
                    what: "Transfer with the wrong read count",
                });
            }
            done += n;
        }
        Ok(())
    }

    fn set_reset(&mut self, asserted: bool) -> Result<()> {
        self.call(Request::SetReset { asserted }, Self::expect_done)
    }

    fn target_voltage(&mut self) -> Result<u16> {
        self.call(Request::ReadVoltage, |r| match r {
            Response::Voltage { millivolts } => Ok(millivolts),
            _ => Err(Error::UnexpectedResponse {
                what: "ReadVoltage with the wrong payload",
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{FrameLoopback, SimTarget};
    use dseg_proto::{Ack, Capabilities};

    fn probe() -> ProtocolProbe<FrameLoopback<SimTarget>> {
        ProtocolProbe::new(FrameLoopback::new(SimTarget::new()))
    }

    #[test]
    fn info_sets_the_frame_limit() {
        let mut p = probe();
        let info = p.info().unwrap();
        assert!(info.capabilities.contains(Capabilities::SWD));
        assert_eq!(p.frame_len, usize::from(info.max_frame_len));
    }

    #[test]
    fn large_batches_are_split_across_frames() {
        let mut p = probe();
        p.set_frame_len(MIN_FRAME_LEN);
        p.connect(Wire::Swd).unwrap();
        let ops = vec![TransferOp::dp_read(0x0); 100];
        let mut reads = Vec::new();
        p.transfer(&ops, &mut reads).unwrap();
        assert_eq!(reads.len(), 100);
        assert!(reads.iter().all(|&v| v == crate::sim::SIM_DPIDR));
        assert!(p.into_inner().exchanges() > 1);
    }

    #[test]
    fn block_reads_fill_long_frames() {
        let mut p = probe();
        // The frame limit of probe-hs.
        p.set_frame_len(2048);
        let mut dp = crate::adi::DebugPort::new(p);
        dp.connect_swd().unwrap();
        dp.power_up(std::time::Duration::from_millis(100)).unwrap();
        let data: Vec<u32> = (0..2048u32).map(|i| i.wrapping_mul(0x0201_0403)).collect();
        let mut mem = crate::adi::MemAp::new(&mut dp, crate::adi::ApAddress::V1(0));
        crate::memory::MemoryAccess::write_block_u32(&mut mem, 0x2000_0000, &data).unwrap();
        let before = dp.probe().transport.exchanges();
        let mut back = vec![0; data.len()];
        let mut mem = crate::adi::MemAp::new(&mut dp, crate::adi::ApAddress::V1(0));
        crate::memory::MemoryAccess::read_block_u32(&mut mem, 0x2000_0000, &mut back).unwrap();
        assert_eq!(back, data);
        // 8 KiB of reads at about 2 KiB a frame, not one frame per 1 KiB run.
        let frames = dp.probe().transport.exchanges() - before;
        assert_eq!(frames, 5);
    }

    #[test]
    fn failed_transfers_report_how_far_they_got() {
        let mut p = probe();
        p.connect(Wire::Swd).unwrap();
        // Power up, then read memory at an unaligned address to make the AP fault.
        let ops = [
            TransferOp::dp_write(0x4, 0x5000_0000),
            TransferOp::dp_write(0x8, 0),
            TransferOp::ap_write(0x0, 0x2300_0012),
            TransferOp::ap_write(0x4, 0x2000_0002),
            TransferOp::ap_read(0xC),
            TransferOp::dp_read(0x0),
        ];
        let mut reads = Vec::new();
        let err = p.transfer(&ops, &mut reads).unwrap_err();
        assert!(
            matches!(
                err,
                Error::Ack {
                    ack: Ack::Fault,
                    completed: 4,
                    requested: 6
                }
            ),
            "{err:?}"
        );
        assert!(reads.is_empty());
    }

    #[test]
    fn requests_before_connect_are_refused() {
        let mut p = probe();
        let err = p
            .transfer(&[TransferOp::dp_read(0x0)], &mut Vec::new())
            .unwrap_err();
        assert!(
            matches!(err, Error::ProbeStatus(dseg_proto::Status::NotConnected)),
            "{err:?}"
        );
    }
}
