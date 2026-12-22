use std::time::Duration;

use dseg_proto::{Ack, Capabilities, FirmwareVersion, ProbeInfo, Wire};

use super::sim::SwdWire;
use super::*;
use crate::Probe;
use crate::adi::{ApAddress, DebugPort, DpRegister, MemAp};
use crate::memory::MemoryAccess;
use crate::sim::{SIM_AP_IDR, SIM_DPIDR, SimTarget};

/// [`SwdHost`] driving a wire-level debug port directly, as a probe that clocks raw SWD
/// cycles would.
struct Bitbang {
    host: SwdHost,
    wire: SwdWire<SimTarget>,
    max_cycles: usize,
    calls: usize,
}

struct WireIo<'a> {
    wire: &'a mut SwdWire<SimTarget>,
    max_cycles: usize,
    calls: &'a mut usize,
}

impl SwdIo for WireIo<'_> {
    fn max_cycles(&self) -> usize {
        self.max_cycles
    }
    fn swd_io(&mut self, cycles: &Cycles) -> Result<Vec<u8>> {
        assert!(cycles.len() <= self.max_cycles.max(MIN_IO_CYCLES));
        *self.calls += 1;
        Ok(self.wire.clock(cycles))
    }
}

impl Bitbang {
    fn new(target: SimTarget) -> Self {
        Self {
            host: SwdHost::new(),
            wire: SwdWire::new(target),
            max_cycles: 16 * 1024,
            calls: 0,
        }
    }

    fn split(&mut self) -> (&mut SwdHost, WireIo<'_>) {
        (
            &mut self.host,
            WireIo {
                wire: &mut self.wire,
                max_cycles: self.max_cycles,
                calls: &mut self.calls,
            },
        )
    }
}

impl Probe for Bitbang {
    fn info(&mut self) -> Result<ProbeInfo> {
        Ok(ProbeInfo {
            firmware: FirmwareVersion::default(),
            capabilities: Capabilities::SWD,
            max_frame_len: u16::MAX,
        })
    }
    fn set_clock(&mut self, hz: u32) -> Result<u32> {
        Ok(hz)
    }
    fn connect(&mut self, _wire: Wire) -> Result<()> {
        self.host.reset();
        Ok(())
    }
    fn disconnect(&mut self) -> Result<()> {
        Ok(())
    }
    fn swj_sequence(&mut self, bit_count: u16, bits: &[u8]) -> Result<()> {
        let (host, mut io) = self.split();
        host.sequence(&mut io, bit_count, bits)
    }
    fn transfer(&mut self, ops: &[TransferOp], reads: &mut Vec<u32>) -> Result<()> {
        let (host, mut io) = self.split();
        host.transfer(&mut io, ops, reads)
    }
    fn write_targetsel(&mut self, targetsel: u32) -> Result<()> {
        let (host, mut io) = self.split();
        host.write_targetsel(&mut io, targetsel)
    }
    fn set_reset(&mut self, asserted: bool) -> Result<()> {
        self.wire.probe().set_reset(asserted)
    }
    fn target_voltage(&mut self) -> Result<u16> {
        Ok(3300)
    }
}

fn connected(bitbang: Bitbang) -> DebugPort<Bitbang> {
    let mut dp = DebugPort::new(bitbang);
    dp.connect_swd().unwrap();
    dp.power_up(Duration::from_millis(100)).unwrap();
    dp
}

fn words(count: u32, seed: u32) -> Vec<u32> {
    (0..count)
        .map(|i| i.wrapping_mul(0x0102_0304) ^ seed)
        .collect()
}

/// Writes `data` at `address` and reads it back through MEM-AP 0.
fn round_trip(dp: &mut DebugPort<Bitbang>, address: u64, data: &[u32]) -> Vec<u32> {
    let mut mem = MemAp::new(dp, ApAddress::V1(0));
    mem.write_block_u32(address, data).unwrap();
    let mut back = vec![0; data.len()];
    mem.read_block_u32(address, &mut back).unwrap();
    back
}

#[test]
fn requests_carry_parity_stop_and_park() {
    // DPIDR read: start, RnW, parity, park.
    assert_eq!(request(Port::Dp, true, 0x0), 0xA5);
    // TARGETSEL write: start, A[2], A[3], park.
    assert_eq!(request(Port::Dp, false, 0xC), 0x99);
    // DRW read: APnDP, RnW, A[2], A[3], even parity 0.
    assert_eq!(request(Port::Ap, true, 0xC), 0x9F);
    // TAR write: APnDP and A[2], an even count, so parity 0.
    assert_eq!(request(Port::Ap, false, 0x4), 0x8B);
}

#[test]
fn cycles_pack_direction_and_level_least_significant_bit_first() {
    let mut cycles = Cycles::new();
    cycles.out_bits(0b101, 3);
    cycles.release(2);
    cycles.idle(4);
    assert_eq!(cycles.len(), 9);
    assert_eq!(cycles.drive(), &[0b1110_0111, 0b1]);
    assert_eq!(cycles.levels(), &[0b0000_0101, 0]);
    assert_eq!(cycles.get(3), None);
    assert_eq!(cycles.get(2), Some(true));
    assert_eq!(
        Cycles::from_packed(cycles.len(), cycles.drive(), cycles.levels()),
        cycles
    );
    let mut transfer = Cycles::new();
    push_transfer(&mut transfer, TransferOp::dp_write(0x8, 0));
    assert_eq!(transfer.len(), TRANSFER_CYCLES);
}

#[test]
fn connecting_reads_dpidr_and_turns_overrun_detection_on() {
    let mut dp = connected(Bitbang::new(SimTarget::new()));
    assert_eq!(dp.idr(), Some(crate::adi::DpIdr(SIM_DPIDR)));
    assert!(dp.probe().wire.overrun_detect());
    // The caller never sees ORUNDETECT.
    let ctrl = dp.read_dp(DpRegister::CTRL_STAT).unwrap();
    assert_eq!(ctrl & 1, 0, "{ctrl:#x}");
    assert_eq!(ctrl & 0xF000_0000, 0xF000_0000, "powered up: {ctrl:#x}");
    assert_eq!(dp.probe().wire.contention, 0);
}

#[test]
fn posted_reads_return_their_own_registers() {
    let mut dp = connected(Bitbang::new(SimTarget::new()));
    assert_eq!(dp.read_ap(ApAddress::V1(0), 0xFC).unwrap(), SIM_AP_IDR);
    let mut reads = Vec::new();
    dp.transfer_ap(
        ApAddress::V1(0),
        &[
            crate::adi::ApOp::write(0x0, 0x2300_0012),
            crate::adi::ApOp::write(0x4, 0x2000_0040),
            crate::adi::ApOp::read(0x0),
            crate::adi::ApOp::read(0x4),
        ],
        &mut reads,
    )
    .unwrap();
    assert_eq!(reads, [0x2300_0012, 0x2000_0040]);
}

#[test]
fn memory_blocks_move_in_one_run_of_cycles_each_way() {
    let mut dp = connected(Bitbang::new(SimTarget::new()));
    let data = words(256, 0);
    let before = dp.probe().calls;
    assert_eq!(round_trip(&mut dp, 0x2000_0400, &data), data);
    // One call writes TAR and CSW, one writes the block, and one reads it.
    assert!(
        dp.probe().calls - before <= 4,
        "{}",
        dp.probe().calls - before
    );
    assert_eq!(dp.probe().wire.contention, 0);
}

#[test]
fn long_batches_are_split_across_calls() {
    let mut bitbang = Bitbang::new(SimTarget::new());
    bitbang.max_cycles = MIN_IO_CYCLES;
    let mut dp = connected(bitbang);
    let data = words(300, 7);
    assert_eq!(round_trip(&mut dp, 0x2000_1000, &data), data);
    assert!(dp.probe().calls > 100);
}

#[test]
fn waits_are_retried_with_overrun_detection() {
    let mut dp = connected(Bitbang::new(SimTarget::new()));
    // The JTAG-to-SWD sequence reads as a broken request to an SW-DP; count from here.
    let errors = dp.probe().wire.protocol_errors;
    dp.probe().wire.wait_every(Some(13));
    let data = words(1024, 0x55AA);
    assert_eq!(round_trip(&mut dp, 0x2000_0000, &data), data);
    let probe = dp.probe();
    assert!(probe.wire.waits > 10, "{}", probe.wire.waits);
    assert_eq!(probe.host.wait_retries(), probe.wire.waits);
    assert!(probe.host.batching());
    assert_eq!(probe.wire.contention, 0);
    assert_eq!(probe.wire.protocol_errors, errors);
}

#[test]
fn idle_cycles_after_access_port_transfers_keep_a_slow_bus_from_waiting() {
    let mut dp = connected(Bitbang::new(SimTarget::new()));
    let data = words(512, 0x1234);
    assert_eq!(round_trip(&mut dp, 0x2000_0000, &data), data);
    let read = |dp: &mut DebugPort<Bitbang>| {
        let mut mem = MemAp::new(dp, ApAddress::V1(0));
        let mut back = vec![0; data.len()];
        mem.read_block_u32(0x2000_0000, &mut back).unwrap();
        assert_eq!(back, data);
    };
    // A read keeps the bus busy for 60 cycles from its request; back-to-back reads
    // come every 46.
    dp.probe().wire.slow_access_port(60);
    read(&mut dp);
    let waits = dp.probe().wire.waits;
    assert!(waits > 10, "{waits}");
    assert_eq!(dp.probe().host.wait_retries(), waits);

    dp.probe().host.set_ap_idle_cycles(16);
    read(&mut dp);
    let probe = dp.probe();
    // Only the reads right after the access-port writes that set up the block (CSW and
    // TAR, whose bus time starts after their data phase) still wait.
    assert!(
        probe.wire.waits - waits <= 4,
        "{} more",
        probe.wire.waits - waits
    );
    assert_eq!(probe.host.ap_idle_cycles(), 16);
    assert_eq!(probe.wire.contention, 0);
}

#[test]
fn the_host_learns_to_idle_after_access_port_writes() {
    let mut dp = connected(Bitbang::new(SimTarget::new()));
    let data = words(4096, 0x77);
    assert_eq!(round_trip(&mut dp, 0x2000_0000, &data), data);
    assert_eq!(dp.probe().host.ap_write_idle_cycles(), 0);
    let read = |dp: &mut DebugPort<Bitbang>| {
        let mut mem = MemAp::new(dp, ApAddress::V1(0));
        let mut back = vec![0; data.len()];
        mem.read_block_u32(0x2000_0000, &mut back).unwrap();
        assert_eq!(back, data);
    };
    // Each access keeps the bus busy for 40 cycles. Back-to-back reads, 46 cycles apart,
    // never wait, but the read 10 cycles after a TAR write's data phase does, as the
    // first DRW read of every 1 KiB does on an nRF5340.
    dp.probe().wire.slow_access_port(40);
    read(&mut dp);
    let waits = dp.probe().wire.waits;
    // 2, 4, 8, 16, then 32 is enough.
    assert_eq!(waits, 5);
    assert_eq!(dp.probe().host.ap_write_idle_cycles(), 32);
    read(&mut dp);
    assert_eq!(dp.probe().wire.waits, waits);

    // Back-to-back writes need the idle cycles too. After 4096 writes without a WAIT the
    // host tries half as many, finds out with one WAIT, and goes back up.
    let more = words(8192, 0x99);
    assert_eq!(round_trip(&mut dp, 0x2000_0000, &more), more);
    let probe = dp.probe();
    assert!(
        probe.wire.waits - waits <= 3,
        "{} more",
        probe.wire.waits - waits
    );
    assert_eq!(probe.host.ap_write_idle_cycles(), 32);
    assert_eq!(probe.host.wait_retries(), probe.wire.waits);
    assert_eq!(probe.wire.contention, 0);
}

#[test]
fn waits_without_overrun_detection_are_retried_one_transfer_at_a_time() {
    let mut bitbang = Bitbang::new(SimTarget::new());
    bitbang.host.set_overrun_detection(false);
    let mut dp = connected(bitbang);
    assert!(!dp.probe().wire.overrun_detect());
    let errors = dp.probe().wire.protocol_errors;
    dp.probe().wire.wait_every(Some(9));
    let data = words(200, 0x1234);
    assert_eq!(round_trip(&mut dp, 0x2000_2000, &data), data);
    let probe = dp.probe();
    assert!(probe.wire.waits > 10);
    assert_eq!(probe.host.wait_retries(), probe.wire.waits);
    assert!(!probe.host.batching());
    assert_eq!(probe.wire.contention, 0);
    assert_eq!(probe.wire.protocol_errors, errors);
}

#[test]
fn faults_are_reported_where_they_happen_and_clear() {
    for overrun_detection in [true, false] {
        let mut bitbang = Bitbang::new(SimTarget::new());
        bitbang.host.set_overrun_detection(overrun_detection);
        let mut dp = connected(bitbang);
        // Word access at an unaligned address: the DRW read faults.
        let ops = [
            TransferOp::ap_write(0x0, 0x2300_0012),
            TransferOp::ap_write(0x4, 0x2000_0002),
            TransferOp::ap_read(0xC),
            TransferOp::dp_read(0x0),
        ];
        let mut reads = Vec::new();
        let err = dp.transfer_raw(&ops, &mut reads).unwrap_err();
        assert!(
            matches!(
                err,
                Error::Ack {
                    ack: Ack::Fault,
                    completed: 2,
                    requested: 4
                }
            ),
            "{err:?}"
        );
        assert!(reads.is_empty());
        // Everything faults until the sticky error is cleared.
        let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
        assert!(mem.read_u32(0x2000_0000).is_err());
        dp.clear_sticky_errors().unwrap();
        let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
        mem.write_u32(0x2000_0000, 0xCAFE).unwrap();
        assert_eq!(mem.read_u32(0x2000_0000).unwrap(), 0xCAFE);
        assert_eq!(dp.probe().wire.contention, 0);
    }
}

#[test]
fn a_failed_final_write_is_reported_in_its_batch() {
    let mut dp = connected(Bitbang::new(SimTarget::new()));
    dp.transfer_raw(
        &[
            TransferOp::ap_write(0x0, 0x2300_0012),
            TransferOp::ap_write(0x4, 0x2000_0002),
        ],
        &mut Vec::new(),
    )
    .unwrap();
    let err = dp
        .transfer_raw(&[TransferOp::ap_write(0xC, 1)], &mut Vec::new())
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::Ack {
                ack: Ack::Fault,
                completed: 0,
                requested: 1
            }
        ),
        "{err:?}"
    );
}

#[test]
fn waits_that_never_end_are_given_up() {
    let mut dp = connected(Bitbang::new(SimTarget::new()));
    dp.probe().wire.inject_waits(u32::MAX);
    let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
    let err = mem.read_u32(0x2000_0000).unwrap_err();
    assert!(matches!(err, Error::Ack { ack: Ack::Wait, .. }), "{err:?}");
    // The debug port is left answering: DPIDR reads never wait.
    assert_eq!(dp.read_dp(DpRegister::DPIDR).unwrap(), SIM_DPIDR);
    dp.probe().wire.cancel_waits();
    let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
    mem.write_u32(0x2000_0010, 5).unwrap();
    assert_eq!(mem.read_u32(0x2000_0010).unwrap(), 5);
}

#[test]
fn reconnecting_turns_overrun_detection_on_before_the_first_access_port_transfer() {
    let mut dp = connected(Bitbang::new(SimTarget::new()));
    // A new connection, as after another tool: the line reset makes the host forget, and
    // nothing writes CTRL/STAT this time.
    dp.connect_swd().unwrap();
    dp.probe().wire.wait_every(Some(5));
    let data = words(64, 3);
    assert_eq!(round_trip(&mut dp, 0x2000_0100, &data), data);
    assert!(dp.probe().host.batching());
    assert!(dp.probe().wire.overrun_detect());
}

#[test]
fn nothing_connected_is_no_response() {
    let mut bitbang = Bitbang::new(SimTarget::new());
    // A debug port that never left lockout: no line reset was sent.
    let err = bitbang
        .transfer(&[TransferOp::dp_read(0x0)], &mut Vec::new())
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::Ack {
                ack: Ack::NoResponse,
                ..
            }
        ),
        "{err:?}"
    );
}
