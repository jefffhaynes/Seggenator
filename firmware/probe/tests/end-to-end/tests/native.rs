//! Debugging through the firmware with dseg's own protocol instead of CMSIS-DAP.

use dseg_core::proto::{Ack, Capabilities, TransferOp, Wire};
use dseg_core::sim::{SharedSim, SimTarget};
use dseg_core::target::{AttachOptions, Target};
use dseg_core::{Error, MemoryAccess, Probe, ProtocolProbe};
use probe_end_to_end::Firmware;

const RAM: u64 = 0x2000_0000;

fn open(sim: &SharedSim) -> ProtocolProbe<Firmware> {
    ProtocolProbe::new(Firmware::new(sim.clone()))
}

#[test]
fn the_probe_introduces_itself() {
    let mut probe = open(&SharedSim::new(SimTarget::new()));
    let info = probe.info().unwrap();
    assert_eq!(info.max_frame_len, 2_048);
    for capability in [
        Capabilities::SWD,
        Capabilities::JTAG,
        Capabilities::SWO,
        Capabilities::TARGET_POWER,
        Capabilities::VOLTAGE_SENSE,
    ] {
        assert!(info.capabilities.contains(capability), "{capability:?}");
    }
    let millivolts = probe.target_voltage().unwrap();
    assert!((3_270..=3_330).contains(&millivolts), "{millivolts} mV");
}

#[test]
fn memory_reads_back_at_every_clock() {
    for clock_hz in [100_000, 1_000_000, 9_000_000, 36_000_000] {
        // 8 KiB, so that requests and answers fill whole frames of several packets.
        let written: Vec<u32> = (0..2_048u32).map(|i| i.wrapping_mul(0x9E37_79B9)).collect();
        let mut read = vec![0; written.len()];
        let mut firmware = Firmware::new(SharedSim::new(SimTarget::new()));
        {
            let mut probe = ProtocolProbe::new(&mut firmware);
            probe.info().unwrap();
            let options = AttachOptions {
                clock_hz: Some(clock_hz),
                ..Default::default()
            };
            let mut target = Target::attach(probe, &options).unwrap();
            let mut memory = target.memory().unwrap();
            memory.write_block_u32(RAM, &written).unwrap();
            memory.read_block_u32(RAM, &mut read).unwrap();
        }
        assert!(read == written, "memory did not read back as written");
        assert_eq!(firmware.wire().contention, 0);
        // The pattern that switches a debug port from JTAG to SWD is no valid request to one that
        // is in SWD already.
        assert_eq!(firmware.wire().protocol_errors, 1);
    }
}

#[test]
fn a_failed_transfer_says_how_far_it_got() {
    let sim = SharedSim::new(SimTarget::new());
    let mut probe = open(&sim);
    let mut reads = Vec::new();
    let id = [TransferOp::dp_read(0x0)];
    assert!(matches!(
        probe.transfer(&id, &mut reads),
        Err(Error::ProbeStatus(_))
    ));

    probe.connect(Wire::Swd).unwrap();
    probe.swj_sequence(56, &[0xFF; 7]).unwrap();
    probe.swj_sequence(8, &[0]).unwrap();
    // Powers the debug port up, then reads memory at an address that is not aligned.
    let operations = [
        TransferOp::dp_read(0x0),
        TransferOp::dp_write(0x4, 0x5000_0000),
        TransferOp::dp_write(0x8, 0),
        TransferOp::ap_write(0x0, 0x2300_0012),
        TransferOp::ap_write(0x4, 0x2000_0002),
        TransferOp::ap_read(0xC),
        TransferOp::dp_read(0x0),
    ];
    let failure = probe.transfer(&operations, &mut reads).unwrap_err();
    assert!(
        matches!(
            failure,
            Error::Ack {
                ack: Ack::Fault,
                completed: 5,
                requested: 7
            }
        ),
        "{failure:?}"
    );
    assert_eq!(reads.len(), 1);

    probe.set_reset(true).unwrap();
    probe.set_reset(false).unwrap();
    assert_eq!(sim.lock().resets, 1);
}
