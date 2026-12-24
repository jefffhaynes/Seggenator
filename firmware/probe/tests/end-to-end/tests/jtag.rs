//! Debugging over JTAG through the firmware: scan chains, and a RISC-V chip.

use dseg_core::cmsis_dap::CmsisDap;
use dseg_core::jtag::{ChainPosition, IdCode, JtagChain};
use dseg_core::proto::Wire;
use dseg_core::riscv::dmi::JtagDtm;
use dseg_core::riscv::{DebugModule, Register};
use dseg_core::sim::jtag::{BasicTap, SimChain, SimTap};
use dseg_core::sim::riscv::{SharedModule, SimDebugModule, SimDtm, SimHart};
use dseg_core::{Error, MemoryAccess, Probe};
use probe_end_to_end::Firmware;

type Dap = CmsisDap<Firmware<SimChain>>;
type Module = DebugModule<JtagDtm<Dap>>;

/// IDCODEs of the GD32VF103's two TAPs, its RISC-V debug module's and its boundary scan's.
const DTM: u32 = 0x1000_563D;
const BOUNDARY_SCAN: u32 = 0x7900_07A3;
const RAM: u64 = 0x8000_0000;

/// What the firmware does with SPI2 at its fastest, in between and at its slowest, and
/// bit-banged.
const CLOCKS: [u32; 5] = [36_000_000, 9_000_000, 1_000_000, 562_500, 100_000];

fn tap(tap: impl SimTap + 'static) -> Box<dyn SimTap> {
    Box::new(tap)
}

fn open(chain: SimChain, clock_hz: u32) -> JtagChain<Dap> {
    let mut dap = CmsisDap::new(Firmware::on_chain(chain)).unwrap();
    dap.set_clock(clock_hz).unwrap();
    dap.connect(Wire::Jtag).unwrap();
    JtagChain::new(dap)
}

/// A RISC-V chip like the GD32VF103, and what is inside.
fn attach(dtm: SimDtm, clock_hz: u32) -> (Module, SharedModule) {
    let inside = dtm.module();
    let chain = SimChain::new(vec![tap(dtm), tap(BasicTap::new(5, BOUNDARY_SCAN))]);
    let mut chain = open(chain, clock_hz);
    let scan = chain.scan_chain().unwrap();
    let dtm = JtagDtm::find(chain, &scan).unwrap();
    (DebugModule::attach(dtm).unwrap(), inside)
}

fn riscv() -> SimDebugModule {
    SimDebugModule::new(vec![SimHart::rv32()])
}

/// Writes and reads back 1 KiB of RAM.
fn round_trip(module: &mut Module) {
    let written: Vec<u32> = (0..256u32).map(|i| i.wrapping_mul(0x9E37_79B9)).collect();
    let mut read = vec![0; written.len()];
    module.write_block_u32(RAM, &written).unwrap();
    module.read_block_u32(RAM, &mut read).unwrap();
    assert!(read == written, "memory did not read back as written");
}

#[test]
fn the_probe_offers_jtag() {
    let mut chain = open(SimChain::new(Vec::new()), 1_000_000);
    assert!(chain.probe().capabilities().jtag());
}

#[test]
fn a_chain_is_scanned_at_every_clock() {
    for clock_hz in CLOCKS {
        let chain = SimChain::new(vec![
            tap(BasicTap::new(5, DTM)),
            tap(BasicTap::without_idcode(8)),
            tap(BasicTap::new(4, 0x4BA0_0477)),
        ]);
        let scan = open(chain, clock_hz).scan_chain().unwrap();
        let idcodes: Vec<_> = scan.devices.iter().map(|device| device.idcode).collect();
        assert_eq!(
            idcodes,
            [Some(IdCode(DTM)), None, Some(IdCode(0x4BA0_0477))],
            "at {clock_hz} Hz"
        );
        assert_eq!(scan.ir_total, 17);
    }
}

#[test]
fn a_register_in_the_middle_of_a_chain_keeps_what_is_written() {
    let chain = SimChain::new(vec![
        tap(BasicTap::new(4, 0x4BA0_0477)),
        tap(BasicTap::new(6, 0x1234_5679).with_user_register(0b10_0010, 71)),
        tap(BasicTap::without_idcode(38)),
    ]);
    let mut chain = open(chain, 18_000_000);
    chain.reset().unwrap();
    let position = ChainPosition::new(&[4, 6, 38], 1).unwrap();
    chain.select(&position, 0b10_0010).unwrap();
    let value = [0x5A, 0xC3, 0x0F, 0x99, 0x01, 0xFE, 0x77, 0x80, 0x55];
    chain.shift_device_dr(&position, &value, 71).unwrap();
    assert_eq!(chain.shift_device_dr(&position, &value, 71).unwrap(), value);
}

#[test]
fn riscv_memory_reads_back_at_every_clock() {
    for clock_hz in CLOCKS {
        let (mut module, _) = attach(SimDtm::new(riscv(), DTM), clock_hz);
        round_trip(&mut module);
    }
}

#[test]
fn riscv_memory_reads_back_when_the_chip_needs_time() {
    let dtm = SimDtm::new(riscv(), DTM).with_required_idle(9, 1);
    let (mut module, _) = attach(dtm, 9_000_000);
    round_trip(&mut module);
}

#[test]
fn a_riscv_hart_halts_and_runs() {
    let (mut module, inside) = attach(SimDtm::new(riscv(), DTM), 9_000_000);
    module.halt().unwrap();
    assert!(inside.lock().unwrap().hart(0).halted());
    module
        .write_register(Register::Gpr(10), 0xCAFE_F00D)
        .unwrap();
    assert_eq!(
        module.read_register(Register::Gpr(10)).unwrap(),
        0xCAFE_F00D
    );
    module.resume().unwrap();
    assert!(!inside.lock().unwrap().hart(0).halted());
}

#[test]
fn a_missing_target_is_an_error_whichever_way_tdo_is_stuck() {
    for level in [false, true] {
        let mut chain = open(SimChain::new(Vec::new()).stuck_tdo(level), 1_000_000);
        let failure = chain.scan_chain().unwrap_err();
        assert!(matches!(failure, Error::NoTarget(_)), "{failure}");
    }
}

#[test]
fn the_reset_line_reaches_the_chip() {
    let (mut module, inside) = attach(SimDtm::new(riscv(), DTM), 9_000_000);
    let probe = module.dmi().chain().probe();
    probe.set_reset(true).unwrap();
    assert!(inside.lock().unwrap().reset_line());
    probe.set_reset(false).unwrap();
    assert!(!inside.lock().unwrap().reset_line());
}
