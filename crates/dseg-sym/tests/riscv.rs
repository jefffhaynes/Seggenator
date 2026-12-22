//! dseg-sym against RISC-V compiler output: `fixture/firmware-riscv.elf`, the test firmware
//! built for RV32IMAFC by `fixture/build.sh`, and `fixture/snapshot-riscv.json`, the
//! machine state when it entered `ratio()` with a zero divisor, taken by
//! `fixture/snapshot-riscv.py` in an emulator.

use std::collections::BTreeMap;
use std::path::PathBuf;

use dseg_sym::{Arch, Frame, Limits, Memory, Registers, Symbols, WriteTarget};
use serde_json::{Value, json};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixture")
        .join(name)
}

fn symbols() -> Symbols {
    Symbols::load(fixture("firmware-riscv.elf")).unwrap()
}

/// Target memory: the image's segments (flash) and the snapshot's RAM.
struct Snapshot {
    bytes: BTreeMap<u64, u8>,
    regs: Registers,
}

impl Snapshot {
    fn load(symbols: &Symbols) -> Self {
        let mut s = Snapshot {
            bytes: BTreeMap::new(),
            regs: Registers::new(Arch::RiscV32),
        };
        for segment in symbols.summary().segments {
            s.poke(segment.address, &segment.data);
        }
        let json: Value =
            serde_json::from_str(&std::fs::read_to_string(fixture("snapshot-riscv.json")).unwrap())
                .unwrap();
        let hex = |v: &Value| {
            u64::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
        };
        for region in json["memory"].as_array().unwrap() {
            let text = region["hex"].as_str().unwrap();
            let data: Vec<u8> = (0..text.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
                .collect();
            s.poke(hex(&region["address"]), &data);
        }
        for (name, value) in json["registers"].as_object().unwrap() {
            assert!(s.regs.set(name, hex(value)), "{name}");
        }
        s
    }

    fn poke(&mut self, address: u64, data: &[u8]) {
        for (i, b) in data.iter().enumerate() {
            self.bytes.insert(address + i as u64, *b);
        }
    }
}

impl Memory for Snapshot {
    fn read(&mut self, address: u64, out: &mut [u8]) -> Result<(), String> {
        for (i, b) in out.iter_mut().enumerate() {
            *b = *self
                .bytes
                .get(&(address + i as u64))
                .ok_or_else(|| format!("{:#010x} is not in the snapshot", address + i as u64))?;
        }
        Ok(())
    }
}

fn unwind(s: &Symbols, mem: &mut Snapshot) -> Vec<Frame> {
    let regs = mem.regs.clone();
    let unwound = s.unwind(&regs, mem, 0);
    assert!(unwound.complete, "{:?}", unwound.note);
    unwound.frames
}

fn names(s: &Symbols, frames: &[Frame]) -> Vec<String> {
    frames
        .iter()
        .map(|f| s.function_at(f.pc).map_or("?".into(), |f| f.name.clone()))
        .collect()
}

#[test]
fn the_image_is_a_riscv_one() {
    let s = symbols();
    assert_eq!(s.arch(), Arch::RiscV32);
    assert_eq!(s.summary().entry, s.functions_named("_start")[0].address);
    let ratio = s.functions_named("ratio")[0].address;
    let line = s.line_at(ratio).unwrap();
    assert_eq!((line.file.as_str(), line.line), ("util.c", 8));
}

#[test]
fn the_stack_unwinds_to_reset() {
    let s = symbols();
    let mut mem = Snapshot::load(&s);
    let frames = unwind(&s, &mut mem);
    assert_eq!(
        names(&s, &frames),
        ["ratio", "motor_step", "main", "Reset_Handler"]
    );
    assert_eq!(frames[0].lookup_pc, frames[0].pc);
    assert_eq!(
        frames[1].pc,
        mem.regs.dwarf(1).unwrap(),
        "ra: into motor_step"
    );
    let call = s.frames_at(frames[1].lookup_pc);
    assert_eq!(call[0].line, Some(53), "the line of the call to ratio");
    // Each caller's stack pointer is its callee's canonical frame address.
    for pair in frames.windows(2) {
        assert_eq!(pair[1].regs.sp(), pair[0].cfa);
    }
}

#[test]
fn locals_decode_in_every_frame() {
    let s = symbols();
    let mut mem = Snapshot::load(&s);
    let frames = unwind(&s, &mut mem);
    let limits = Limits::default();

    let ratio = s.locals(&frames[0], 0, &mut mem, limits);
    let a = ratio.iter().find(|l| l.name == "a").unwrap();
    assert!(a.argument);
    assert_eq!(a.value, 80);
    assert_eq!(a.location.as_deref(), Some("a0"));
    let b = ratio.iter().find(|l| l.name == "b").unwrap();
    assert_eq!(b.value, 0);
    assert_eq!(b.location.as_deref(), Some("a1"));

    let step = s.locals(&frames[1], 0, &mut mem, limits);
    let motor = step.iter().find(|l| l.name == "motor").unwrap();
    assert_eq!(motor.type_name, "motor_t *");
    assert_eq!(motor.value, "0x20000000 <g_motor>");

    // An expression in a frame sees that frame's locals.
    let speed = s
        .inspect("motor->speed", Some((&frames[1], 0)), &mut mem, limits)
        .unwrap();
    assert_eq!(
        speed.value,
        s.inspect("g_motor.speed", None, &mut mem, limits)
            .unwrap()
            .value
    );
}

#[test]
fn a_register_variable_is_written_through_its_register() {
    let s = symbols();
    let mut mem = Snapshot::load(&s);
    let frames = unwind(&s, &mut mem);
    let w = s
        .prepare_write("b", Some((&frames[0], 0)), &mut mem, &json!(3))
        .unwrap();
    assert_eq!(
        w.target,
        WriteTarget::Register {
            name: "a1".into(),
            value: 3
        }
    );
}
