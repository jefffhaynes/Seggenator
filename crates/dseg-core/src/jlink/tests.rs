use std::time::Duration;

use dseg_proto::Ack;

use super::sim::{self, JLinkSim};
use super::*;
use crate::adi::{ApAddress, DebugPort, DpRegister, MemAp};
use crate::memory::MemoryAccess;
use crate::sim::{SIM_DPIDR, SimTarget};

fn probe() -> JLink<JLinkSim<SimTarget>> {
    JLink::new(
        JLinkSim::new(SimTarget::new()),
        Some("J-Link".into()),
        Some("000123456789".into()),
    )
    .unwrap()
}

fn connected(link: JLink<JLinkSim<SimTarget>>) -> DebugPort<JLink<JLinkSim<SimTarget>>> {
    let mut dp = DebugPort::new(link);
    dp.connect_swd().unwrap();
    dp.power_up(Duration::from_millis(100)).unwrap();
    dp
}

fn words(count: u32, seed: u32) -> Vec<u32> {
    (0..count)
        .map(|i| i.wrapping_mul(0x0103_0507) ^ seed)
        .collect()
}

#[test]
fn opening_reads_what_the_probe_is() {
    let mut link = probe();
    assert_eq!(link.firmware(), sim::FIRMWARE);
    let hardware = link.hardware_version().unwrap();
    assert_eq!((hardware.kind, hardware.major, hardware.minor), (0, 11, 0));
    assert_eq!(hardware.text(), "J-Link V11.00");
    assert_eq!(link.interfaces(), 0b11);
    assert_eq!(link.speeds().unwrap().max_hz(), 15_000_000);
    assert!(link.capabilities().has(cap::SELECT_IF));
    let details = link.details();
    assert_eq!(details.protocol.as_deref(), Some("J-Link V11.00"));
    assert_eq!(details.firmware.as_deref(), Some(sim::FIRMWARE));
    assert_eq!(details.serial_number.as_deref(), Some("000123456789"));
    let info = link.info().unwrap();
    assert_eq!(info.firmware.major, 11);
    assert!(info.capabilities.contains(Capabilities::SWD));
    // Every reply was read: the emulated probe refuses a command otherwise.
    assert_eq!(
        link.transport().commands(),
        [
            cmd::GET_CAPS,
            cmd::GET_CAPS_EX,
            cmd::VERSION,
            cmd::GET_HW_VERSION,
            cmd::SELECT_IF,
            cmd::GET_SPEEDS,
            cmd::GET_MAX_MEM_BLOCK
        ]
    );
}

#[test]
fn hardware_versions_decode_from_decimal_digits() {
    // SEGGER's example: 60000 is a J-Link V6.00.
    let v6 = HardwareVersion::from_u32(60_000);
    assert_eq!((v6.kind, v6.major, v6.minor, v6.revision), (0, 6, 0, 0));
    let pro = HardwareVersion::from_u32(3_04_10_02);
    assert_eq!(
        (pro.kind, pro.major, pro.minor, pro.revision),
        (3, 4, 10, 2)
    );
    assert_eq!(pro.text(), "J-Link Pro V4.10");
}

#[test]
fn a_j_link_without_swd_is_refused() {
    let no_select_if = JLinkSim::new(SimTarget::new()).with_caps(1 | (1 << cap::GET_HW_VERSION));
    let err = JLink::new(no_select_if, None, None).unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err:?}");
    let jtag_only = JLinkSim::new(SimTarget::new()).with_interfaces(1 << interface::JTAG);
    let err = JLink::new(jtag_only, None, None).unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err:?}");
}

#[test]
fn the_clock_is_set_again_after_selecting_swd() {
    let mut link = probe();
    // Before connecting, the clock is only remembered.
    assert_eq!(link.set_clock(7_000_000).unwrap(), 6_666_666);
    assert_eq!(link.transport().speed_khz(), 0);
    link.connect(Wire::Swd).unwrap();
    assert_eq!(link.transport().interface(), u32::from(interface::SWD));
    assert_eq!(link.transport().speed_khz(), 7000);
    // Faster than the probe goes is its fastest.
    assert_eq!(link.set_clock(100_000_000).unwrap(), 15_000_000);
    assert_eq!(link.transport().speed_khz(), 15_000);
}

#[test]
fn connecting_without_a_clock_uses_4_mhz() {
    let mut link = probe();
    link.connect(Wire::Swd).unwrap();
    assert_eq!(link.transport().speed_khz(), 4000);
}

#[test]
fn jtag_selects_the_jtag_interface() {
    let mut link = probe();
    link.connect(Wire::Jtag).unwrap();
    assert_eq!(link.transport().interface(), u32::from(interface::JTAG));
    assert_eq!(link.transport().speed_khz(), 4000);
}

#[test]
fn jtag_is_refused_by_a_j_link_without_it() {
    let sim = JLinkSim::new(SimTarget::new()).with_interfaces(1 << interface::SWD);
    let mut link = JLink::new(sim, None, None).unwrap();
    assert!(
        !link
            .info()
            .unwrap()
            .capabilities
            .contains(Capabilities::JTAG)
    );
    assert!(matches!(
        link.connect(Wire::Jtag),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn transfers_before_connecting_are_refused() {
    let mut link = probe();
    let err = link
        .transfer(&[TransferOp::dp_read(0x0)], &mut Vec::new())
        .unwrap_err();
    assert!(
        matches!(err, Error::ProbeStatus(Status::NotConnected)),
        "{err:?}"
    );
}

#[test]
fn reset_and_voltage() {
    let mut link = probe();
    link.set_reset(true).unwrap();
    assert!(link.transport().reset_asserted());
    link.set_reset(false).unwrap();
    assert!(!link.transport().reset_asserted());
    assert_eq!(link.transport().probe().resets, 1);
    assert_eq!(link.target_voltage().unwrap(), 3300);
}

#[test]
fn a_debug_port_answers_through_the_j_link() {
    let mut dp = connected(probe());
    assert_eq!(dp.idr(), Some(crate::adi::DpIdr(SIM_DPIDR)));
    assert_eq!(dp.read_dp(DpRegister::CTRL_STAT).unwrap() & 1, 0);
    let wire = dp.probe().transport().wire();
    assert!(wire.overrun_detect());
    assert_eq!(wire.contention, 0);
}

#[test]
fn memory_moves_in_few_commands() {
    let mut dp = connected(probe());
    let data = words(256, 0);
    let before = dp.probe().transport().jtag3_cycles().len();
    {
        let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
        mem.write_block_u32(0x2000_0400, &data).unwrap();
        let mut back = vec![0; data.len()];
        mem.read_block_u32(0x2000_0400, &mut back).unwrap();
        assert_eq!(back, data);
    }
    let commands = dp.probe().transport().jtag3_cycles().len() - before;
    assert!(commands <= 6, "{commands} HW_JTAG3 commands");
    assert_eq!(dp.probe().transport().wire().contention, 0);
}

#[test]
fn several_1kib_runs_share_a_command() {
    let mut dp = connected(probe());
    let data = words(4096, 0x0F0F);
    MemAp::new(&mut dp, ApAddress::V1(0))
        .write_block_u32(0x2000_0000, &data)
        .unwrap();
    let before = dp.probe().transport().jtag3_cycles().len();
    let mut back = vec![0; data.len()];
    MemAp::new(&mut dp, ApAddress::V1(0))
        .read_block_u32(0x2000_0000, &mut back)
        .unwrap();
    assert_eq!(back, data);
    let cycles = &dp.probe().transport().jtag3_cycles()[before..];
    // 16 KiB is 16 runs of a TAR write, 256 reads and an RDBUFF read, about 11,900
    // cycles each; the emulated probe's buffer takes 46,416 cycles, so a command carries
    // nearly four runs.
    assert!(cycles.len() <= 5, "{cycles:?}");
    assert!(cycles.iter().any(|&c| c > 3 * 11_900), "{cycles:?}");
}

#[test]
fn a_small_buffer_splits_commands() {
    let sim = JLinkSim::new(SimTarget::new()).with_max_mem_block(260);
    let mut dp = connected(JLink::new(sim, None, None).unwrap());
    let data = words(300, 9);
    let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
    mem.write_block_u32(0x2000_0000, &data).unwrap();
    let mut back = vec![0; data.len()];
    mem.read_block_u32(0x2000_0000, &mut back).unwrap();
    assert_eq!(back, data);
    let cycles = dp.probe().transport().jtag3_cycles();
    // (260 - 4) / 2 bytes of each bit array: 1024 cycles.
    assert!(cycles.iter().all(|&c| c <= 1024), "{cycles:?}");
    assert!(cycles.len() > 10);
}

#[test]
fn waits_are_retried() {
    let mut dp = connected(probe());
    dp.probe().transport().wire().wait_every(Some(11));
    let data = words(1000, 0xA5A5);
    let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
    mem.write_block_u32(0x2000_0000, &data).unwrap();
    let mut back = vec![0; data.len()];
    mem.read_block_u32(0x2000_0000, &mut back).unwrap();
    assert_eq!(back, data);
    let waits = dp.probe().transport().wire().waits;
    assert!(waits > 10);
    assert_eq!(dp.probe().swd().wait_retries(), waits);
}

#[test]
fn faults_are_reported_and_clear() {
    let mut dp = connected(probe());
    let ops = [
        TransferOp::ap_write(0x0, 0x2300_0012),
        TransferOp::ap_write(0x4, 0x2000_0002),
        TransferOp::ap_read(0xC),
    ];
    let err = dp.transfer_raw(&ops, &mut Vec::new()).unwrap_err();
    assert!(
        matches!(
            err,
            Error::Ack {
                ack: Ack::Fault,
                completed: 2,
                ..
            }
        ),
        "{err:?}"
    );
    dp.clear_sticky_errors().unwrap();
    let mut mem = MemAp::new(&mut dp, ApAddress::V1(0));
    mem.write_u32(0x2000_0000, 7).unwrap();
    assert_eq!(mem.read_u32(0x2000_0000).unwrap(), 7);
}

#[test]
fn targetsel_reaches_the_bus() {
    let mut link = probe();
    link.connect(Wire::Swd).unwrap();
    // TARGETSEL only counts right after a line reset.
    link.swj_sequence(51, &[0xFF; 7]).unwrap();
    link.swj_sequence(8, &[0]).unwrap();
    link.write_targetsel(0x0100_2927).unwrap();
    assert_eq!(link.transport().wire().targetsels, 1);
}

#[test]
fn a_failed_io_command_is_an_error() {
    let mut link = probe();
    link.connect(Wire::Swd).unwrap();
    // Leave SWD behind the driver's back: the probe refuses SWD cycles in JTAG mode.
    link.transport()
        .write(&[cmd::SELECT_IF, interface::JTAG])
        .unwrap();
    let mut previous = [0u8; 4];
    link.transport().read(&mut previous).unwrap();
    let err = link.swj_sequence(8, &[0]).unwrap_err();
    assert!(matches!(err, Error::Target(_)), "{err:?}");
}

/// A J-Link reports SWDIO as sampled just after each rising edge. On a J-Link V11 reading
/// an nRF5340's `DPIDR`, the acknowledge came back in the turnaround cycle (sample 8 from
/// the request's start bit), the data from sample 11 and the parity at sample 43, one
/// cycle earlier than a probe sampling before the rising edge reports them.
#[test]
fn the_emulated_j_link_samples_after_the_rising_edge_like_a_real_one() {
    let mut sim = JLinkSim::new(SimTarget::new());
    sim.write(&[cmd::SELECT_IF, interface::SWD]).unwrap();
    sim.read(&mut [0u8; 4]).unwrap();
    let mut cycles = crate::swd::Cycles::new();
    cycles.out_bits(u64::MAX, 56);
    cycles.idle(2);
    let start = cycles.len();
    cycles.out_bits(
        u64::from(crate::swd::request(dseg_proto::Port::Dp, true, 0)),
        8,
    );
    cycles.release(38);
    cycles.idle(8);
    let bytes = cycles.len().div_ceil(8);
    let mut command = vec![cmd::HW_JTAG3, 0];
    command.extend_from_slice(&(cycles.len() as u16).to_le_bytes());
    command.extend_from_slice(cycles.drive());
    command.extend_from_slice(cycles.levels());
    sim.write(&command).unwrap();
    let mut reply = vec![0u8; bytes + 1];
    sim.read(&mut reply).unwrap();
    assert_eq!(reply[bytes], 0, "status");
    let sample = |i: usize| crate::swd::bit(&reply, start + i);
    // OK is 0b001, least significant bit first.
    assert_eq!((sample(8), sample(9), sample(10)), (true, false, false));
    let value = (0..32).fold(0u32, |v, i| v | (u32::from(sample(11 + i)) << i));
    assert_eq!(value, SIM_DPIDR);
    assert_eq!(sample(43), SIM_DPIDR.count_ones() % 2 == 1);
}

#[test]
fn samples_move_one_cycle_later_across_commands() {
    // Two runs of 10 cycles: samples after the rising edges, 0b11_0000_0101 and
    // 0b00_0000_0010, least significant bit first.
    let mut carry = true;
    let first = super::sampled_before_rising_edges(&[0b0000_0101, 0b11], 10, &mut carry);
    assert_eq!(first, [0b0000_1011, 0b10]);
    assert!(carry);
    let second = super::sampled_before_rising_edges(&[0b0000_0010, 0b00], 10, &mut carry);
    assert_eq!(second, [0b0000_0101, 0b00]);
    assert!(!carry);
}
