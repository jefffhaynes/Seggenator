//! dseg-sym against real compiler output: `fixture/firmware.elf` (built by
//! `fixture/build.sh`) and `fixture/snapshot.json`, the machine state of that firmware
//! when it reached the division by zero in `ratio()`, taken by `fixture/snapshot.py` in an
//! emulator.

use std::collections::BTreeMap;
use std::path::PathBuf;

use dseg_sym::{Error, Frame, Limits, Memory, Registers, SymbolKind, Symbols, WriteTarget};
use serde_json::{Value, json};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixture")
        .join(name)
}

fn symbols() -> Symbols {
    Symbols::load(fixture("firmware.elf")).unwrap()
}

/// Target memory: the image's segments (flash) and the snapshot's RAM.
#[derive(Default)]
struct Snapshot {
    bytes: BTreeMap<u64, u8>,
    regs: Registers,
}

impl Snapshot {
    fn load(symbols: &Symbols) -> Self {
        let mut s = Snapshot::default();
        for segment in symbols.summary().segments {
            s.poke(segment.address, &segment.data);
        }
        let json: Value =
            serde_json::from_str(&std::fs::read_to_string(fixture("snapshot.json")).unwrap())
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
            s.regs.set(name, hex(value));
        }
        s.regs.msp = s.regs.sp().map(|sp| sp as u32);
        s.regs.psp = Some(0);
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

#[test]
fn the_image_is_indexed() {
    let s = symbols();
    let summary = s.summary();
    assert!(summary.has_debug_info);
    assert_eq!(summary.entry, s.functions_named("Reset_Handler")[0].address);
    for name in [
        "pid_update",
        "motor_step",
        "main",
        "ratio",
        "util_count",
        "HardFault_Handler",
    ] {
        assert_eq!(s.functions_named(name).len(), 1, "{name}");
    }
    let names: Vec<&str> = s.globals().iter().map(|g| g.name.as_str()).collect();
    for name in [
        "g_motor", "errors", "g_ticks", "counter", "g_ptr", "g_table", "g_word", "vectors",
    ] {
        assert!(names.contains(&name), "{name} in {names:?}");
    }
    assert_eq!(names.iter().filter(|n| **n == "counter").count(), 2);
    assert!(summary.load_size > 0);
    assert!(s.files().iter().any(|f| f == "main.c"), "{:?}", s.files());
}

#[test]
fn addresses_map_to_source() {
    let s = symbols();
    let ratio = s.functions_named("ratio")[0].address;
    assert_eq!(s.symbolize(ratio + 4).as_deref(), Some("ratio+0x4"));
    let g_motor = s
        .globals()
        .iter()
        .find(|g| g.name == "g_motor")
        .unwrap()
        .address;
    assert_eq!(s.symbolize(g_motor + 4).as_deref(), Some("g_motor+4"));
    let line = s.line_at(ratio).unwrap();
    assert_eq!((line.file.as_str(), line.line), ("util.c", 8));

    // clamp() is inlined into motor_step: two frames at its code.
    let motor_step = s.functions_named("motor_step")[0];
    let inlined = (motor_step.address..motor_step.address + motor_step.size)
        .step_by(2)
        .find(|&a| s.frames_at(a).len() == 2)
        .expect("clamp is inlined somewhere in motor_step");
    let frames = s.frames_at(inlined);
    assert_eq!(frames[0].function.as_deref(), Some("clamp"));
    assert!(frames[0].inlined);
    assert_eq!(frames[1].function.as_deref(), Some("motor_step"));
    assert_eq!(frames[1].line, Some(50), "the call of clamp is on line 50");
}

#[test]
fn locations_resolve_to_breakpoint_addresses() {
    let s = symbols();
    let ratio = s.functions_named("ratio")[0].address;
    let r = s.resolve_location("util.c:8").unwrap();
    assert_eq!(r.addresses, vec![ratio]);
    assert_eq!(r.function.as_deref(), Some("ratio"));

    let r = s.resolve_location("util.c:7").unwrap();
    assert_eq!(r.line, Some(8));
    assert_eq!(r.note.as_deref(), Some("line 7 has no code; using line 8"));

    let pid = s.functions_named("pid_update")[0];
    let r = s.resolve_location("pid_update").unwrap();
    assert_eq!(r.addresses.len(), 1);
    assert!(r.addresses[0] > pid.address && r.addresses[0] < pid.address + pid.size);
    assert_eq!(
        r.line,
        Some(28),
        "past the prologue, at the first line of the body"
    );

    assert_eq!(s.resolve_location("0x1c4").unwrap().addresses, vec![0x1c4]);
    let e = s.resolve_location("pid_updte").unwrap_err();
    assert!(e.to_string().contains("did you mean `pid_update`"), "{e}");
    let e = s.resolve_location("mian.c:3").unwrap_err();
    assert!(e.to_string().contains("did you mean `main.c`"), "{e}");
}

#[test]
fn lookup_finds_by_name_pattern_line_and_address() {
    let s = symbols();
    let (found, more) = s.lookup("motor_*", 10);
    assert!(!more);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "motor_step");
    assert_eq!(
        found[0].type_name.as_deref(),
        Some("void (motor_t * motor, int32_t target)")
    );

    let (found, _) = s.lookup("g_motor", 10);
    assert_eq!(found[0].kind, SymbolKind::Variable);
    assert_eq!(found[0].type_name.as_deref(), Some("motor_t"));
    assert_eq!(found[0].line, Some(8));

    let (found, _) = s.lookup("util.c:8", 10);
    assert_eq!(found[0].kind, SymbolKind::Line);
    assert_eq!(found[0].name, "ratio");

    let (found, _) = s.lookup("0x1c6", 10);
    assert_eq!(found[0].name, "ratio+0x2");

    let (found, _) = s.lookup("counter", 10);
    let names: Vec<&str> = found.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["counter", "counter"]);
    let (found, more) = s.lookup("g_*", 2);
    assert_eq!(found.len(), 2);
    assert!(more);
}

#[test]
fn globals_decode_with_their_types() {
    let s = symbols();
    let mut mem = Snapshot::load(&s);
    let limits = Limits::default();
    let motor = s.inspect("g_motor", None, &mut mem, limits).unwrap();
    assert_eq!(motor.type_name, "motor_t");
    assert_eq!(motor.address, Some(0x2000_0000));
    let v = &motor.value;
    assert_eq!(v["state"], "MOTOR_RUN (2)");
    assert_eq!(v["pid"]["kp"], 0.5);
    assert_eq!(v["pid"]["ki"], 0.25);
    assert_eq!(v["samples"], json!([4, 3, 1, 0, 5, 6, 7, 8]));
    assert!(
        v["name"].as_str().unwrap().ends_with("\"left\""),
        "{}",
        v["name"]
    );
    assert_eq!(v["flags"], 5);
    assert_eq!(v["mode"], 3);
    assert_eq!(v["enabled"], true);
    assert!(!motor.truncated);

    let speed = s.inspect("g_motor.speed", None, &mut mem, limits).unwrap();
    assert_eq!(speed.type_name, "int32_t");
    assert_eq!(
        s.inspect("*g_ptr", None, &mut mem, limits).unwrap().value,
        speed.value
    );
    assert_eq!(
        s.inspect("g_motors[0]->speed", None, &mut mem, limits)
            .unwrap()
            .value,
        speed.value
    );
    assert_eq!(
        s.inspect("g_ptr", None, &mut mem, limits).unwrap().value,
        "0x20000004 <g_motor+4>"
    );
    let address = s.inspect("&g_motor.pid", None, &mut mem, limits).unwrap();
    assert_eq!(address.type_name, "struct pid_ctrl *");
    assert_eq!(address.value, "0x20000008 <g_motor+8>");
    assert_eq!(
        s.inspect("g_motor.pid.kp", None, &mut mem, limits)
            .unwrap()
            .type_name,
        "float"
    );
    assert_eq!(
        s.inspect("errors[2]", None, &mut mem, limits)
            .unwrap()
            .type_name,
        "uint32_t"
    );
    assert_eq!(
        s.inspect("g_motors", None, &mut mem, limits)
            .unwrap()
            .type_name,
        "motor_t *const[2]"
    );

    // Statics of the same name in two files.
    assert_eq!(
        s.inspect("main.c::counter", None, &mut mem, limits)
            .unwrap()
            .value,
        43
    );
    assert_eq!(
        s.inspect("util.c::counter", None, &mut mem, limits)
            .unwrap()
            .value,
        8
    );
    let e = s.inspect("counter", None, &mut mem, limits).unwrap_err();
    assert!(e.to_string().contains("main.c::counter"), "{e}");

    let word = s.inspect("g_word", None, &mut mem, limits).unwrap();
    assert_eq!(word.type_name, "union word");
    // 1.0f plus the 8 util_count() returned: one union, three views.
    assert_eq!(word.value["u"], 0x3f80_0008);
    assert!((word.value["f"].as_f64().unwrap() - 1.0).abs() < 1e-5);
    assert_eq!(word.value["bytes"], json!([8, 0, 0x80, 0x3f]));

    let table = s.inspect("g_table", None, &mut mem, limits).unwrap();
    assert!(table.truncated);
    assert_eq!(table.value.as_array().unwrap().len(), 17);
    assert_eq!(table.value[16], "... 48 more");
}

#[test]
fn bad_expressions_say_what_to_do() {
    let s = symbols();
    let mut mem = Snapshot::load(&s);
    let limits = Limits::default();
    let e = s.inspect("errors[9]", None, &mut mem, limits).unwrap_err();
    assert_eq!(
        e,
        Error::Unavailable("index 9 is out of range for uint32_t[4] (0 to 3)".into())
    );
    let e = s
        .inspect("g_motor.sped", None, &mut mem, limits)
        .unwrap_err();
    assert!(e.to_string().contains("it has state, speed, pid"), "{e}");
    let e = s.inspect("g_moter", None, &mut mem, limits).unwrap_err();
    assert!(e.to_string().contains("did you mean `g_motor`"), "{e}");
    let e = s.inspect("pid_update", None, &mut mem, limits).unwrap_err();
    assert!(e.to_string().contains("is a function"), "{e}");
    let e = s.inspect("g_motor +", None, &mut mem, limits).unwrap_err();
    assert!(matches!(e, Error::Syntax(_)), "{e}");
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
fn the_stack_unwinds_to_reset() {
    let s = symbols();
    let mut mem = Snapshot::load(&s);
    let frames = unwind(&s, &mut mem);
    assert_eq!(
        names(&s, &frames),
        ["ratio", "motor_step", "main", "Reset_Handler"]
    );
    assert_eq!(frames[0].lookup_pc, frames[0].pc);
    assert_eq!(frames[1].pc, 0x176, "the return address into motor_step");
    let call = s.frames_at(frames[1].lookup_pc);
    assert_eq!(call[0].line, Some(53), "the line of the call to ratio");
    assert!(frames.iter().all(|f| f.interrupted_by.is_none()));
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
    assert_eq!(a.location.as_deref(), Some("r0"));
    let b = ratio.iter().find(|l| l.name == "b").unwrap();
    assert_eq!(b.value, 0);

    let step = s.locals(&frames[1], 0, &mut mem, limits);
    let motor = step.iter().find(|l| l.name == "motor").unwrap();
    assert_eq!(motor.type_name, "motor_t *");
    assert_eq!(motor.value, "0x20000000 <g_motor>");
    assert_eq!(step[0].name, "motor", "arguments come first");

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
    assert_eq!(
        s.inspect("b", Some((&frames[0], 0)), &mut mem, limits)
            .unwrap()
            .location
            .as_deref(),
        Some("r1")
    );
}

#[test]
fn exception_frames_unwind_to_the_faulting_code() {
    let s = symbols();
    let mut mem = Snapshot::load(&s);
    // Enter HardFault the way the core does: push the basic frame on the main stack.
    let r = mem.regs.clone();
    let sp = (r.sp().unwrap() - 32) & !7;
    let stacked: Vec<u32> = vec![
        r.core[0].unwrap(),
        r.core[1].unwrap(),
        r.core[2].unwrap(),
        r.core[3].unwrap(),
        r.core[12].unwrap(),
        r.core[14].unwrap(),
        r.core[15].unwrap(),
        r.xpsr.unwrap(),
    ];
    let bytes: Vec<u8> = stacked.iter().flat_map(|w| w.to_le_bytes()).collect();
    mem.poke(sp, &bytes);
    let mut regs = r.clone();
    regs.set("sp", sp);
    regs.set("msp", sp);
    regs.set("lr", 0xFFFF_FFF9);
    regs.set("pc", s.functions_named("HardFault_Handler")[0].address);
    regs.set("xpsr", (1 << 24) | 3);

    let unwound = s.unwind(&regs, &mut mem, 0);
    assert!(unwound.complete, "{:?}", unwound.note);
    let frames = unwound.frames;
    assert_eq!(
        names(&s, &frames),
        [
            "HardFault_Handler",
            "ratio",
            "motor_step",
            "main",
            "Reset_Handler"
        ]
    );
    assert_eq!(frames[1].interrupted_by.as_deref(), Some("HardFault"));
    assert_eq!(frames[1].pc, 0x1c4);
    assert_eq!(
        frames[1].lookup_pc, 0x1c4,
        "the faulting instruction itself"
    );
    assert_eq!(frames[1].regs.sp(), r.sp());
}

#[test]
fn writes_are_checked_against_types() {
    let s = symbols();
    let mut mem = Snapshot::load(&s);
    let w = s
        .prepare_write("g_motor.speed", None, &mut mem, &json!(-5))
        .unwrap();
    assert_eq!(
        w.target,
        WriteTarget::Memory {
            address: 0x2000_0004,
            bytes: (-5i32).to_le_bytes().to_vec()
        }
    );
    let w = s
        .prepare_write("g_motor.state", None, &mut mem, &json!("MOTOR_FAULT"))
        .unwrap();
    assert_eq!(w.old, "MOTOR_RUN (2)");
    assert_eq!(
        w.target,
        WriteTarget::Memory {
            address: 0x2000_0000,
            bytes: vec![7, 0, 0, 0]
        }
    );
    let w = s
        .prepare_write("g_motor.pid.kp", None, &mut mem, &json!(1.5))
        .unwrap();
    assert_eq!(
        w.target,
        WriteTarget::Memory {
            address: 0x2000_0008,
            bytes: 1.5f32.to_le_bytes().to_vec()
        }
    );

    // A bitfield write keeps its neighbours.
    let w = s
        .prepare_write("g_motor.flags", None, &mut mem, &json!(9))
        .unwrap();
    let WriteTarget::Memory { address, bytes } = w.target else {
        panic!()
    };
    assert!(address > 0x2000_0000);
    let mut patched = Snapshot::load(&s);
    patched.poke(address, &bytes);
    let after = s
        .inspect("g_motor", None, &mut patched, Limits::default())
        .unwrap();
    assert_eq!(after.value["flags"], 9);
    assert_eq!(after.value["mode"], 3);
    assert_eq!(after.value["enabled"], true);

    // A true or false variable takes a boolean, 0 or 1, or the word as text.
    let mut enabled = |value| {
        let w = s
            .prepare_write("g_motor.enabled", None, &mut mem, &value)
            .map_err(|e| e.to_string())?;
        let WriteTarget::Memory { address, bytes } = w.target else {
            panic!()
        };
        let mut patched = Snapshot::load(&s);
        patched.poke(address, &bytes);
        let after = s
            .inspect("g_motor", None, &mut patched, Limits::default())
            .unwrap();
        Ok::<_, String>(after.value["enabled"].clone())
    };
    for value in [json!(false), json!(0), json!("false"), json!(" FALSE ")] {
        assert_eq!(enabled(value), Ok(json!(false)));
    }
    for value in [json!(true), json!(1), json!("true")] {
        assert_eq!(enabled(value), Ok(json!(true)));
    }
    assert!(
        enabled(json!("maybe"))
            .unwrap_err()
            .contains("true or false")
    );

    let e = s
        .prepare_write("g_motor.flags", None, &mut mem, &json!(16))
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "16 does not fit uint16_t (4-bit field): it takes 0 to 15"
    );
    let e = s
        .prepare_write("g_motor.state", None, &mut mem, &json!("MOTOR_STOP"))
        .unwrap_err();
    assert!(
        e.to_string().contains("MOTOR_IDLE, MOTOR_RUN, MOTOR_FAULT"),
        "{e}"
    );
    let e = s
        .prepare_write("g_motor.samples[0]", None, &mut mem, &json!(256))
        .unwrap_err();
    assert!(e.to_string().contains("0 to 255"), "{e}");
    let e = s
        .prepare_write("g_motor.pid", None, &mut mem, &json!(1))
        .unwrap_err();
    assert!(e.to_string().contains("aggregate"), "{e}");

    // A local in a register is written through the register.
    let frames = unwind(&s, &mut mem);
    let w = s
        .prepare_write("b", Some((&frames[0], 0)), &mut mem, &json!(2))
        .unwrap();
    assert_eq!(
        w.target,
        WriteTarget::Register {
            name: "r1".into(),
            value: 2
        }
    );
}
