//! The server end to end on simulated targets: sessions, leases, confirmations, the
//! journal, RTT, breakpoints and run_until on the demo target; flashing, faults,
//! backtraces and variables on a simulated STM32F407 running the dseg-sym test firmware.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dseg_api::{Api, ApiResult, Call, ClientInfo, ClientKind, ErrorKind};
use dseg_engine::sim::riscv::{SimDebugModule, SimHart};
use dseg_engine::sim::{SimChip, SimTarget, Stm32F4Sim};
use dseg_engine::{Engine, EngineConfig};
use dseg_server::sim::{Demo, Scenario};
use dseg_server::{Server, ServerConfig};
use serde_json::{Value, json};

async fn call(
    server: &Server,
    who: &Arc<ClientInfo>,
    method: &str,
    params: Value,
) -> ApiResult<Value> {
    server.call(Call::json(who.clone(), method, params)?).await
}

fn agent() -> Arc<ClientInfo> {
    Arc::new(ClientInfo::new(1, "test-agent", ClientKind::Agent))
}

fn person() -> Arc<ClientInfo> {
    Arc::new(ClientInfo::new(2, "jeff", ClientKind::Person))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn demo_target_sessions_leases_confirmations_rtt_and_breakpoints() {
    let demo = Demo::start(Scenario::Steady);
    let server = Server::new(demo.engine.clone(), ServerConfig::default());
    let (agent, person) = (agent(), person());

    let d = call(&server, &agent, "api.describe", json!({}))
        .await
        .unwrap();
    assert_eq!(
        d["methods"].as_array().unwrap().len(),
        dseg_api::registry::METHODS.len()
    );
    assert_eq!(server.methods().len(), dseg_api::registry::METHODS.len());

    let probes = call(&server, &agent, "probe.list", json!({}))
        .await
        .unwrap();
    assert_eq!(probes["probes"].as_array().unwrap().len(), 1, "{probes}");
    assert_eq!(probes["next"][0]["method"], "session.open");

    let e = call(&server, &agent, "core.halt", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::NotFound);
    assert_eq!(e.next[0].method, "session.open");

    let opened = call(&server, &agent, "session.open", json!({}))
        .await
        .unwrap();
    assert_eq!(opened["opened"], true, "{opened}");
    assert_eq!(opened["session"], "ses:1");
    assert_eq!(opened["state"]["run"], "running");
    let joined = call(&server, &person, "session.open", json!({}))
        .await
        .unwrap();
    assert_eq!(joined["opened"], false);
    assert_eq!(joined["session"], "ses:1");

    // RTT: the demo firmware logs; capture finds the control block by scanning RAM.
    let mut status = Value::Null;
    for _ in 0..50 {
        status = call(&server, &agent, "session.status", json!({}))
            .await
            .unwrap();
        if status["rtt"]["attached"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(status["rtt"]["attached"], true, "{status}");
    let mut got = Value::Null;
    for _ in 0..20 {
        let r = call(
            &server,
            &agent,
            "rtt.read",
            json!({"cursor": 0, "filter": "ch:0", "wait_ms": 500}),
        )
        .await
        .unwrap();
        if !r["lines"].as_array().unwrap().is_empty() {
            got = r;
            break;
        }
    }
    assert!(
        got["lines"].as_array().is_some_and(|l| !l.is_empty()),
        "no RTT lines"
    );
    assert_eq!(got["next"][0]["method"], "rtt.read");
    let recent = call(&server, &agent, "rtt.read", json!({"max_lines": 3}))
        .await
        .unwrap();
    assert!(recent["lines"].as_array().unwrap().len() <= 3);
    let activity = call(&server, &agent, "rtt.summary", json!({}))
        .await
        .unwrap();
    assert!(activity["records"].as_u64().unwrap() > 0, "{activity}");

    // Control takes the lease; a person takes it over; reading works for everyone.
    let halted = call(&server, &agent, "core.halt", json!({})).await.unwrap();
    assert_eq!(halted["was_running"], true);
    assert_eq!(halted["state"]["run"], "halted");
    // The state block names the controller only to the others.
    assert!(halted["state"].get("controlled_by").is_none(), "{halted}");
    let seen = call(&server, &person, "session.status", json!({}))
        .await
        .unwrap();
    assert_eq!(seen["state"]["controlled_by"], "test-agent (agent)");
    assert_eq!(seen["rtt"]["up_channels"][0]["index"], 0);
    assert_eq!(seen["rtt"]["up_channels"][0]["name"], "Terminal");
    assert_eq!(seen["rtt"]["up_channels"][1]["format"], "cbor");
    let regs = call(
        &server,
        &agent,
        "core.registers",
        json!({"names": ["pc", "SP"]}),
    )
    .await
    .unwrap();
    assert_eq!(regs["registers"].as_array().unwrap().len(), 2);
    call(&server, &person, "core.resume", json!({}))
        .await
        .unwrap();
    let e = call(&server, &agent, "core.halt", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::LeaseHeld, "{e:?}");
    assert!(e.message.contains("jeff (person)"), "{}", e.message);
    assert_eq!(e.next[0].method, "lease.status");
    call(
        &server,
        &agent,
        "mem.read",
        json!({"address": "0x20000000", "length": 16}),
    )
    .await
    .unwrap();
    let lease = call(&server, &agent, "lease.status", json!({}))
        .await
        .unwrap();
    assert_eq!(lease["holder"], "jeff (person)");
    assert_eq!(lease["yours"], false);
    call(&server, &person, "lease.release", json!({}))
        .await
        .unwrap();
    call(&server, &agent, "core.halt", json!({})).await.unwrap();

    // RAM writes are checked by reading back.
    let w = call(
        &server,
        &agent,
        "mem.write",
        json!({"address": "0x2001f000", "hex": "01020304"}),
    )
    .await
    .unwrap();
    assert_eq!(w["verified"], true, "{w}");
    let r = call(
        &server,
        &agent,
        "mem.read",
        json!({"address": "0x2001f000", "length": 4, "format": "words"}),
    )
    .await
    .unwrap();
    assert_eq!(r["words"][0], "0x04030201");
    let e = call(
        &server,
        &agent,
        "mem.write",
        json!({"address": "0x100", "hex": "00"}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        e.kind,
        ErrorKind::Unsupported,
        "flash is not written by mem.write"
    );

    // A write to option bytes needs a person's confirmation, which only a person gives.
    let params = json!({"address": "0x1fffc000", "hex": "aa"});
    let e = call(&server, &agent, "mem.write", params.clone())
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::ConfirmationRequired, "{e:?}");
    let cfm = e.details.as_ref().unwrap()["confirmation"]
        .as_str()
        .unwrap()
        .to_owned();
    let pending = call(&server, &person, "confirm.list", json!({}))
        .await
        .unwrap();
    assert_eq!(pending["pending"].as_array().unwrap().len(), 1);
    let e = call(
        &server,
        &agent,
        "confirm.grant",
        json!({"confirmation": cfm}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::PolicyDenied);
    let granted = call(
        &server,
        &person,
        "confirm.grant",
        json!({"confirmation": cfm}),
    )
    .await
    .unwrap();
    assert_eq!(granted["granted"], true);
    let mut confirmed = params.clone();
    confirmed["_meta"] = json!({"confirmation": cfm});
    let w = call(&server, &agent, "mem.write", confirmed.clone())
        .await
        .unwrap();
    assert_eq!(w["length"], 1);
    let e = call(&server, &agent, "mem.write", confirmed)
        .await
        .unwrap_err();
    assert!(e.message.contains("already used"), "{}", e.message);

    // A breakpoint by address, and run_until stopping at it.
    let bp = call(
        &server,
        &agent,
        "breakpoint.set",
        json!({"location": "0x00000200"}),
    )
    .await
    .unwrap();
    let handle = bp["breakpoint"].as_str().unwrap().to_owned();
    assert_eq!(bp["next"][0]["method"], "core.run_until");
    let runner = {
        let server = server.clone();
        let agent = agent.clone();
        let handle = handle.clone();
        tokio::spawn(async move {
            call(
                &server,
                &agent,
                "core.run_until",
                json!({"until": [{"breakpoint": handle}], "timeout_ms": 5000}),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(demo.simulator.sim.lock().execute_to(0x200));
    let outcome = runner.await.unwrap().unwrap();
    assert_eq!(outcome["stopped_by"], "breakpoint", "{outcome}");
    assert_eq!(outcome["condition"], 0);
    assert_eq!(outcome["state"]["halt_reason"]["breakpoint"], handle);
    let list = call(&server, &agent, "breakpoint.list", json!({}))
        .await
        .unwrap();
    assert_eq!(list["breakpoints"][0]["hits"], 1);

    // A run that times out, halting.
    let timed = call(
        &server,
        &agent,
        "core.run_until",
        json!({"timeout_ms": 200, "on_timeout": "halt"}),
    )
    .await
    .unwrap();
    assert_eq!(timed["stopped_by"], "timeout");
    assert_eq!(timed["state"]["run"], "halted");
    let cleared = call(&server, &agent, "breakpoint.clear", json!({"all": true}))
        .await
        .unwrap();
    assert_eq!(cleared["cleared"].as_array().unwrap().len(), 1);

    // Instruction steps.
    let pc0 = call(&server, &agent, "core.registers", json!({"names": ["pc"]}))
        .await
        .unwrap()["registers"][0]["value"]
        .clone();
    let stepped = call(
        &server,
        &agent,
        "core.step",
        json!({"mode": "instruction", "count": 3}),
    )
    .await
    .unwrap();
    assert_eq!(stepped["steps"], 3);
    assert_ne!(stepped["to"]["address"], pc0);
    let e = call(&server, &agent, "core.step", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::NoImage, "source steps need an image");

    // Events and the journal.
    let ev = call(
        &server,
        &agent,
        "events.wait",
        json!({"after": 0, "kinds": ["lease"], "timeout_ms": 100}),
    )
    .await
    .unwrap();
    assert!(
        ev["event"]["summary"]
            .as_str()
            .unwrap()
            .contains("took control"),
        "{ev}"
    );
    let journal = call(
        &server,
        &person,
        "record.query",
        json!({"client": "test-agent", "limit": 50}),
    )
    .await
    .unwrap();
    let methods: Vec<&str> = journal["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["method"].as_str().unwrap())
        .collect();
    assert!(methods.contains(&"mem.write"), "{methods:?}");
    assert!(methods.contains(&"core.halt"), "{methods:?}");
    let refused = call(
        &server,
        &person,
        "record.query",
        json!({"errors_only": true, "limit": 50}),
    )
    .await
    .unwrap();
    assert!(
        refused["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["outcome"] == "lease_held"),
        "{refused}"
    );

    // The same idempotency key gives the first answer without running again.
    let keyed = json!({"address": "0x2001f010", "hex": "0a", "_meta": {"idempotency_key": "k1"}});
    let a = call(&server, &agent, "mem.write", keyed.clone())
        .await
        .unwrap();
    let b = call(&server, &agent, "mem.write", keyed).await.unwrap();
    assert_eq!(a, b);

    // Resources.
    let slice = call(
        &server,
        &agent,
        "resource.read",
        json!({"uri": "dseg://ses/1/mem/0x20000000?len=32"}),
    )
    .await
    .unwrap();
    assert!(
        slice["text"].as_str().unwrap().starts_with("20000000:"),
        "{slice}"
    );

    let closed = call(&server, &agent, "session.close", json!({}))
        .await
        .unwrap();
    assert_eq!(closed["session"], "ses:1");
    let sessions = call(&server, &agent, "session.list", json!({}))
        .await
        .unwrap();
    assert!(sessions["sessions"].as_array().unwrap().is_empty());
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../dseg-sym/tests/fixture")
        .join(name)
}

fn hex_u32(v: &Value) -> u32 {
    u32::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stm32f4_flash_fault_backtrace_and_variables() {
    let engine = Engine::new(EngineConfig {
        usb: false,
        ..Default::default()
    });
    let simulator = engine.add_simulator(SimTarget::with_chip(SimChip::Stm32F4(
        Stm32F4Sim::stm32f407(),
    )));
    let server = Server::new(
        engine,
        ServerConfig {
            rtt: false,
            ..Default::default()
        },
    );
    let agent = agent();
    let elf = fixture("firmware-stm32f4.elf");

    let opened = call(
        &server,
        &agent,
        "session.open",
        json!({"image": elf.display().to_string()}),
    )
    .await
    .unwrap();
    assert_eq!(opened["image"]["status"], "differs", "{opened}");
    assert!(
        opened["chip"]["name"].as_str().unwrap().contains("STM32F4"),
        "{opened}"
    );

    let flashed = call(&server, &agent, "flash.program", json!({"then": "run"}))
        .await
        .unwrap();
    assert_eq!(flashed["job_state"], "done", "{flashed}");
    assert_eq!(flashed["verified"], true);
    assert_eq!(flashed["image"]["status"], "matches");
    assert_eq!(flashed["state"]["image"], "matches");

    // Put the core where the firmware divides by zero, then take the fault.
    let snapshot: Value =
        serde_json::from_slice(&std::fs::read(fixture("snapshot-stm32f4.json")).unwrap()).unwrap();
    {
        let mut sim = simulator.sim.lock();
        for region in snapshot["memory"].as_array().unwrap() {
            let address = hex_u32(&region["address"]);
            let text = region["hex"].as_str().unwrap();
            let bytes: Vec<u8> = (0..text.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
                .collect();
            sim.poke_bytes(address, &bytes);
        }
        let regs = &snapshot["registers"];
        for (i, name) in [
            "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12",
        ]
        .iter()
        .enumerate()
        {
            sim.set_core_register(i, hex_u32(&regs[*name]));
        }
        sim.set_core_register(14, hex_u32(&regs["lr"]));
        sim.set_core_register(16, hex_u32(&regs["xpsr"]));
        sim.set_core_register(17, hex_u32(&regs["sp"]));
    }
    // The fault enters UsageFault_Handler through a vector table in RAM.
    let handler = call(
        &server,
        &agent,
        "sym.lookup",
        json!({"query": "UsageFault_Handler"}),
    )
    .await
    .unwrap();
    let handler = hex_u32(&handler["matches"][0]["location"]["address"]);
    {
        let mut sim = simulator.sim.lock();
        sim.poke(0x2001_0000 + 4 * 6, handler | 1);
        sim.poke(0xE000_ED08, 0x2001_0000);
    }
    let runner = {
        let server = server.clone();
        let agent = agent.clone();
        tokio::spawn(async move {
            call(
                &server,
                &agent,
                "core.run_until",
                json!({"until": [{"fault": true}], "timeout_ms": 5000}),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    let pc = hex_u32(&snapshot["registers"]["pc"]);
    simulator.sim.lock().raise_fault(6, pc, 1 << 25, 0);
    let outcome = runner.await.unwrap().unwrap();
    assert_eq!(outcome["stopped_by"], "fault", "{outcome}");
    assert_eq!(outcome["fault"]["causes"][0], "DIVBYZERO", "{outcome}");
    assert_eq!(
        outcome["fault"]["location"]["function"], "ratio",
        "{outcome}"
    );
    assert_eq!(outcome["next"][0]["method"], "fault.diagnose");

    let d = call(&server, &agent, "fault.diagnose", json!({}))
        .await
        .unwrap();
    assert_eq!(d["faulted"], true, "{d}");
    assert_eq!(d["state"]["pc"]["function"], "UsageFault_Handler", "{d}");
    assert_eq!(d["exception"], "UsageFault");
    assert_eq!(d["location"]["file"], "util.c");
    assert_eq!(d["location"]["line"], 8);
    let frames: Vec<&str> = d["backtrace"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["location"]["function"].as_str().unwrap_or("?"))
        .collect();
    assert_eq!(&frames[..3], ["ratio", "motor_step", "main"], "{d}");
    assert_eq!(d["backtrace"][1]["location"]["line"], 53);
    assert!(
        d["summary"]
            .as_str()
            .unwrap()
            .contains("called from motor_step"),
        "{}",
        d["summary"]
    );

    let bt = call(&server, &agent, "core.backtrace", json!({"locals": true}))
        .await
        .unwrap();
    assert!(bt["frames"].as_array().unwrap().len() >= 4, "{bt}");

    // Variables by name, in the faulting frame and globally.
    let counter = call(
        &server,
        &agent,
        "var.inspect",
        json!({"expression": "main.c::counter"}),
    )
    .await
    .unwrap();
    assert_eq!(counter["value"], 43, "{counter}");
    let set = call(
        &server,
        &agent,
        "var.set",
        json!({"expression": "main.c::counter", "value": 44}),
    )
    .await
    .unwrap();
    assert_eq!(set["old"], 43);
    assert_eq!(set["new"], 44);
    let motor = call(
        &server,
        &agent,
        "var.inspect",
        json!({"expression": "g_motor"}),
    )
    .await
    .unwrap();
    assert!(motor["type"].as_str().unwrap().contains("motor"), "{motor}");
    let e = call(
        &server,
        &agent,
        "var.inspect",
        json!({"expression": "no_such_thing"}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::SymbolNotFound);

    let found = call(&server, &agent, "sym.lookup", json!({"query": "motor_*"}))
        .await
        .unwrap();
    assert!(
        found["matches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["name"] == "motor_step"),
        "{found}"
    );
    let source = call(
        &server,
        &agent,
        "sym.source",
        json!({"file": "main.c", "from_line": 53, "to_line": 53}),
    )
    .await
    .unwrap();
    assert_eq!(source["lines"].as_array().unwrap().len(), 1, "{source}");
    assert!(
        source["lines"][0].as_str().unwrap().contains("ratio("),
        "{source}"
    );

    // Breakpoints by function and by line, with a condition checked at set time.
    let bp = call(
        &server,
        &agent,
        "breakpoint.set",
        json!({"location": "motor_step"}),
    )
    .await
    .unwrap();
    assert_eq!(bp["location"]["function"], "motor_step", "{bp}");
    let bp2 = call(
        &server,
        &agent,
        "breakpoint.set",
        json!({"location": "main.c:53", "condition": "counter > 40"}),
    )
    .await
    .unwrap();
    assert_eq!(bp2["condition"], "counter > 40");
    let e = call(
        &server,
        &agent,
        "breakpoint.set",
        json!({"location": "main.c:53", "condition": "x >"}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidParams);
    let list = call(&server, &agent, "breakpoint.list", json!({}))
        .await
        .unwrap();
    assert_eq!(list["breakpoints"].as_array().unwrap().len(), 2);

    let journal = call(
        &server,
        &agent,
        "record.query",
        json!({"method": "target.fault"}),
    )
    .await
    .unwrap();
    assert_eq!(journal["entries"].as_array().unwrap().len(), 1, "{journal}");
}

/// Waits until the session's RTT capture has found the control block.
async fn wait_for_rtt(server: &Server, who: &Arc<ClientInfo>) {
    for _ in 0..100 {
        let status = call(server, who, "session.status", json!({}))
            .await
            .unwrap();
        if status["rtt"]["attached"] == true {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("RTT never attached");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn demo_firmware_faults_halts_logging_and_resets() {
    let demo = Demo::start(Scenario::Demo);
    let server = Server::new(demo.engine.clone(), ServerConfig::default());
    let agent = agent();
    call(&server, &agent, "session.open", json!({}))
        .await
        .unwrap();
    wait_for_rtt(&server, &agent).await;

    // The firmware's shell faults on request instead of waiting for its twelve seconds.
    let sent = call(&server, &agent, "rtt.send", json!({"text": "fault"}))
        .await
        .unwrap();
    assert!(sent["summary"].is_string(), "{sent}");
    let ran = call(
        &server,
        &agent,
        "core.run_until",
        json!({"until": [{"fault": true}], "timeout_ms": 5000}),
    )
    .await
    .unwrap();
    assert_eq!(ran["stopped_by"], "fault", "{ran}");
    assert_eq!(ran["state"]["run"], "halted");
    let summary = ran["summary"].as_str().unwrap();
    assert!(summary.contains("DIVBYZERO"), "{summary}");
    assert!(summary.contains("at 0x00001a2c"), "{summary}");

    let diagnosis = call(&server, &agent, "fault.diagnose", json!({}))
        .await
        .unwrap();
    assert_eq!(diagnosis["faulted"], true, "{diagnosis}");
    assert_eq!(diagnosis["next"][0]["method"], "session.load_image");
    let logged = diagnosis["rtt_tail"]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l["text"].as_str().unwrap_or("").contains("HardFault"));
    assert!(logged, "{diagnosis}");

    // A halted core logs nothing.
    let before = call(&server, &agent, "session.status", json!({}))
        .await
        .unwrap()["rtt"]["records"]
        .clone();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let after = call(&server, &agent, "session.status", json!({}))
        .await
        .unwrap()["rtt"]["records"]
        .clone();
    assert_eq!(before, after);
    let last = call(&server, &agent, "rtt.read", json!({"max_lines": 1}))
        .await
        .unwrap();

    // Once it runs again, the watchdog resets the chip and the firmware boots.
    let ran = call(
        &server,
        &agent,
        "core.run_until",
        json!({"until": [{"reset": true}], "timeout_ms": 5000}),
    )
    .await
    .unwrap();
    assert_eq!(ran["stopped_by"], "reset", "{ran}");
    // The boot message comes right after the reset, so it may be in the log already.
    let boot = call(
        &server,
        &agent,
        "rtt.read",
        json!({"cursor": last["next_cursor"], "filter": "/boot 2/", "wait_ms": 5000}),
    )
    .await
    .unwrap();
    assert_eq!(boot["lines"].as_array().unwrap().len(), 1, "{boot}");
    // core.run_until only looks at new lines. This one comes every second.
    let ran = call(
        &server,
        &agent,
        "core.run_until",
        json!({"until": [{"rtt": {"match": "heartbeat"}}], "timeout_ms": 5000}),
    )
    .await
    .unwrap();
    assert_eq!(ran["stopped_by"], "rtt", "{ran}");
    let journal = call(&server, &agent, "record.query", json!({"client": "target"}))
        .await
        .unwrap();
    let events: Vec<&str> = journal["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["method"].as_str())
        .collect();
    assert!(events.contains(&"target.fault"), "{events:?}");
    assert!(events.contains(&"target.reset"), "{events:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stm32f4_demo_board_runs_real_firmware_symbols() {
    let dir = std::env::temp_dir().join(format!("dseg-server-demo-{}", std::process::id()));
    let engine = Engine::new(EngineConfig {
        usb: false,
        ..Default::default()
    });
    let demo = Demo::stm32f4(engine, Scenario::Steady, &dir).unwrap();
    let elf = demo.image.clone().unwrap();
    assert!(elf.exists());
    let server = Server::new(
        demo.engine.clone(),
        ServerConfig {
            images: vec![(demo.simulator.id.clone(), elf.clone())],
            ..Default::default()
        },
    );
    let agent = agent();

    // The image loads by itself and matches what is in flash.
    let opened = call(&server, &agent, "session.open", json!({}))
        .await
        .unwrap();
    assert_eq!(opened["image"]["status"], "matches", "{opened}");
    wait_for_rtt(&server, &agent).await;

    // g_ticks counts while the core runs.
    let first = call(
        &server,
        &agent,
        "var.inspect",
        json!({"expression": "g_ticks"}),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let later = call(
        &server,
        &agent,
        "var.inspect",
        json!({"expression": "g_ticks"}),
    )
    .await
    .unwrap();
    assert!(
        later["value"].as_u64() > first["value"].as_u64(),
        "{first} {later}"
    );

    let halted = call(&server, &agent, "core.halt", json!({})).await.unwrap();
    assert_eq!(halted["state"]["pc"]["function"], "ratio", "{halted}");
    assert!(
        halted["summary"]
            .as_str()
            .unwrap()
            .contains("in ratio at util.c:8")
    );
    let trace = call(&server, &agent, "core.backtrace", json!({"locals": true}))
        .await
        .unwrap();
    let functions: Vec<&str> = trace["frames"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["location"]["function"].as_str())
        .collect();
    assert_eq!(functions[..3], ["ratio", "motor_step", "main"], "{trace}");
    let source = call(
        &server,
        &agent,
        "sym.source",
        json!({"file": "util.c", "from_line": 6, "to_line": 9}),
    )
    .await
    .unwrap();
    assert!(source["lines"].to_string().contains("a / b"), "{source}");

    // The fault: halted by vector catch in UsageFault_Handler, with the firmware's last
    // words in the diagnosis.
    call(&server, &agent, "core.resume", json!({}))
        .await
        .unwrap();
    demo.fault_now();
    let ran = call(
        &server,
        &agent,
        "core.run_until",
        json!({"until": [{"fault": true}], "timeout_ms": 5000}),
    )
    .await
    .unwrap();
    assert_eq!(ran["stopped_by"], "fault", "{ran}");
    let d = call(&server, &agent, "fault.diagnose", json!({}))
        .await
        .unwrap();
    assert_eq!(d["exception"], "UsageFault", "{d}");
    assert_eq!(d["location"]["function"], "ratio");
    assert_eq!(d["location"]["line"], 8);
    assert_eq!(d["state"]["pc"]["function"], "UsageFault_Handler");
    assert!(
        d["rtt_tail"].to_string().contains("in ratio (util.c:8)"),
        "{d}"
    );

    // Resumed, the watchdog resets it and it runs again.
    let ran = call(
        &server,
        &agent,
        "core.run_until",
        json!({"until": [{"reset": true}], "timeout_ms": 5000}),
    )
    .await
    .unwrap();
    assert_eq!(ran["stopped_by"], "reset", "{ran}");
    call(&server, &agent, "session.close", json!({}))
        .await
        .unwrap();
    drop(server);
    drop(demo);
    assert!(!dir.exists());
}

/// A client whose connection closes while one of its long polls waits (as an app window's
/// rtt.read does) must not be listed on the session again when that poll finishes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_closed_client_is_not_listed_again_when_its_long_poll_ends() {
    let demo = Demo::start(Scenario::Steady);
    let server = Server::new(demo.engine.clone(), ServerConfig::default());
    let (agent, window) = (agent(), person());
    call(&server, &agent, "session.open", json!({}))
        .await
        .unwrap();
    wait_for_rtt(&server, &agent).await;
    // A call notes its client on the session once it has answered.
    call(&server, &window, "session.status", json!({}))
        .await
        .unwrap();
    let status = call(&server, &agent, "session.status", json!({}))
        .await
        .unwrap();
    assert!(status["clients"].to_string().contains("jeff"), "{status}");

    // A read for lines that never come waits its full wait_ms.
    let poll = {
        let (server, window) = (server.clone(), window.clone());
        let cursor = status["rtt"]["cursor"].as_u64().unwrap();
        tokio::spawn(async move {
            call(
                &server,
                &window,
                "rtt.read",
                json!({"cursor": cursor, "filter": "/no line says this/", "wait_ms": 400}),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    server.client_gone(window.id);
    poll.await.unwrap().unwrap();

    let status = call(&server, &agent, "session.status", json!({}))
        .await
        .unwrap();
    assert!(!status["clients"].to_string().contains("jeff"), "{status}");
}

/// One Intel HEX record.
fn ihex_record(kind: u8, address: u16, data: &[u8]) -> String {
    let mut bytes = vec![data.len() as u8, (address >> 8) as u8, address as u8, kind];
    bytes.extend_from_slice(data);
    let sum = bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    bytes.push(sum.wrapping_neg());
    let hex: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
    format!(":{hex}\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn flash_raw_binaries_intel_hex_and_erase() {
    let engine = Engine::new(EngineConfig {
        usb: false,
        ..Default::default()
    });
    engine.add_simulator(SimTarget::with_chip(SimChip::Stm32F4(
        Stm32F4Sim::stm32f407(),
    )));
    let server = Server::new(
        engine,
        ServerConfig {
            rtt: false,
            ..Default::default()
        },
    );
    let agent = agent();
    call(&server, &agent, "session.open", json!({}))
        .await
        .unwrap();
    let dir = std::env::temp_dir().join(format!("dseg-server-flash-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let read = |address: &str, length: u32| {
        let (server, agent, address) = (server.clone(), agent.clone(), address.to_owned());
        async move {
            let r = call(
                &server,
                &agent,
                "mem.read",
                json!({"address": address, "length": length, "format": "hex"}),
            )
            .await
            .unwrap();
            r["data"].as_str().unwrap().to_owned()
        }
    };

    // A raw binary needs to be told where it goes; the error says where flash starts.
    let pattern: Vec<u8> = (0..64u8).collect();
    let bin = dir.join("app.bin");
    std::fs::write(&bin, &pattern).unwrap();
    let e = call(
        &server,
        &agent,
        "flash.program",
        json!({"image": bin.display().to_string()}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidParams, "{e:?}");
    assert_eq!(e.next[0].params["base_address"], "0x08000000");
    let flashed = call(
        &server,
        &agent,
        "flash.program",
        json!({"image": bin.display().to_string(), "base_address": "0x08020000", "then": "halt"}),
    )
    .await
    .unwrap();
    assert_eq!(flashed["verified"], true, "{flashed}");
    assert_eq!(flashed["file"], bin.display().to_string());
    assert!(
        flashed["summary"]
            .as_str()
            .unwrap()
            .starts_with("Flashed app.bin: 64 bytes")
    );
    let hex_of = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    assert_eq!(read("0x08020000", 64).await, hex_of(&pattern));

    // Intel HEX carries its own addresses.
    let hex = dir.join("app.hex");
    std::fs::write(
        &hex,
        ihex_record(4, 0, &[0x08, 0x04])
            + &ihex_record(0, 0x0010, &[0xDE, 0xAD, 0xBE, 0xEF])
            + &ihex_record(1, 0, &[]),
    )
    .unwrap();
    let e = call(
        &server,
        &agent,
        "flash.program",
        json!({"image": hex.display().to_string(), "base_address": "0x08000000"}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidParams);
    call(
        &server,
        &agent,
        "flash.program",
        json!({"image": hex.display().to_string(), "then": "halt"}),
    )
    .await
    .unwrap();
    assert_eq!(read("0x08040010", 4).await, "deadbeef");

    // Erasing a range keeps the bytes around it, even in the same sector.
    let erased = call(
        &server,
        &agent,
        "flash.erase",
        json!({"address": "0x08020010", "length": 16}),
    )
    .await
    .unwrap();
    assert_eq!(erased["erased"], "0x08020010..0x08020020", "{erased}");
    assert!(
        erased["summary"]
            .as_str()
            .unwrap()
            .starts_with("Erased 0x08020010..0x08020020")
    );
    let mut expected = pattern.clone();
    expected[16..32].fill(0xFF);
    assert_eq!(read("0x08020000", 64).await, hex_of(&expected));

    for bad in [
        json!({}),
        json!({"all": true, "address": "0x08000000", "length": 4}),
        json!({"address": "0x08000000"}),
    ] {
        let e = call(&server, &agent, "flash.erase", bad).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidParams);
    }
    let e = call(
        &server,
        &agent,
        "flash.erase",
        json!({"address": "0x20000000", "length": 4}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::OutOfRange, "{e:?}");

    let all = call(&server, &agent, "flash.erase", json!({"all": true}))
        .await
        .unwrap();
    assert_eq!(all["erased"], "all", "{all}");
    assert_eq!(read("0x08020000", 4).await, "ffffffff");
    assert_eq!(read("0x08040010", 4).await, "ffffffff");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn run_until_says_why_it_halted() {
    let demo = Demo::start(Scenario::Steady);
    let server = Server::new(demo.engine.clone(), ServerConfig::default());
    let agent = agent();
    call(&server, &agent, "session.open", json!({}))
        .await
        .unwrap();
    wait_for_rtt(&server, &agent).await;

    let ran = call(
        &server,
        &agent,
        "core.run_until",
        json!({"until": [{"fault": true}, {"rtt": {"match": "rpm=", "halt": true}}], "timeout_ms": 5000}),
    )
    .await
    .unwrap();
    assert_eq!(ran["stopped_by"], "rtt", "{ran}");
    let reason = &ran["state"]["halt_reason"];
    assert_eq!(reason["kind"], "rtt_match", "{ran}");
    assert_eq!(reason["condition"], 1);
    assert_eq!(reason["seq"], ran["rtt_match"]["seq"]);
    // It stays the reason while the core is halted, for every client.
    let status = call(&server, &person(), "session.status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["state"]["halt_reason"]["kind"], "rtt_match");
    // A timeout that halts says so; a plain halt afterwards is a request again.
    let ran = call(
        &server,
        &agent,
        "core.run_until",
        json!({"until": [{"rtt": {"match": "no such line"}}], "timeout_ms": 200, "on_timeout": "halt"}),
    )
    .await
    .unwrap();
    assert_eq!(ran["stopped_by"], "timeout", "{ran}");
    assert_eq!(ran["state"]["halt_reason"]["kind"], "timeout", "{ran}");
    call(&server, &agent, "core.resume", json!({}))
        .await
        .unwrap();
    let halted = call(&server, &agent, "core.halt", json!({})).await.unwrap();
    assert_eq!(
        halted["state"]["halt_reason"]["kind"], "request",
        "{halted}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watchpoints_by_address_and_symbol() {
    let dir = std::env::temp_dir().join(format!("dseg-server-watch-{}", std::process::id()));
    let engine = Engine::new(EngineConfig {
        usb: false,
        ..Default::default()
    });
    let demo = Demo::stm32f4(engine, Scenario::Steady, &dir).unwrap();
    let elf = demo.image.clone().unwrap();
    let server = Server::new(
        demo.engine.clone(),
        ServerConfig {
            images: vec![(demo.simulator.id.clone(), elf)],
            ..Default::default()
        },
    );
    let agent = agent();
    call(&server, &agent, "session.open", json!({}))
        .await
        .unwrap();

    // A variable's watchpoint covers the variable, and names it.
    let set = call(
        &server,
        &agent,
        "watchpoint.set",
        json!({"symbol": "g_ticks"}),
    )
    .await
    .unwrap();
    assert_eq!(set["length"], 4, "{set}");
    assert_eq!(set["access"], "write", "{set}");
    assert_eq!(set["symbol"], "g_ticks", "{set}");
    assert!(
        set["summary"]
            .as_str()
            .unwrap()
            .contains("Watching writes to 4 byte(s)"),
        "{set}"
    );
    let ticks = set["address"].clone();

    // Setting it again changes nothing; a different kind at the same address replaces it.
    call(
        &server,
        &agent,
        "watchpoint.set",
        json!({"symbol": "g_ticks"}),
    )
    .await
    .unwrap();
    let list = call(&server, &agent, "watchpoint.list", json!({}))
        .await
        .unwrap();
    assert_eq!(list["watchpoints"].as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list["hardware_slots"], 4, "{list}");
    assert_eq!(list["free_slots"], 3, "{list}");
    let replaced = call(
        &server,
        &agent,
        "watchpoint.set",
        json!({"address": ticks, "length": 4, "access": "read_write"}),
    )
    .await
    .unwrap();
    assert_eq!(replaced["access"], "read_write", "{replaced}");
    let list = call(&server, &agent, "watchpoint.list", json!({}))
        .await
        .unwrap();
    assert_eq!(list["watchpoints"].as_array().unwrap().len(), 1, "{list}");

    // One by address; then they run out, and the error says what to do.
    call(
        &server,
        &agent,
        "watchpoint.set",
        json!({"address": "0x20001000", "length": 8, "access": "read"}),
    )
    .await
    .unwrap();
    for at in ["0x20001100", "0x20001200"] {
        call(&server, &agent, "watchpoint.set", json!({"address": at}))
            .await
            .unwrap();
    }
    let full = call(
        &server,
        &agent,
        "watchpoint.set",
        json!({"address": "0x20001300"}),
    )
    .await
    .unwrap_err();
    assert_eq!(full.next[0].method, "watchpoint.list", "{full:?}");

    // Bad requests.
    let neither = call(&server, &agent, "watchpoint.set", json!({}))
        .await
        .unwrap_err();
    assert_eq!(neither.kind, ErrorKind::InvalidParams, "{neither:?}");
    let empty = call(
        &server,
        &agent,
        "watchpoint.set",
        json!({"address": "0x20001300", "length": 0}),
    )
    .await
    .unwrap_err();
    assert_eq!(empty.kind, ErrorKind::InvalidParams, "{empty:?}");

    // Watchpoints are control calls: a client without control cannot set them.
    let other = Arc::new(ClientInfo::new(3, "other-agent", ClientKind::Agent));
    let held = call(&server, &other, "watchpoint.clear", json!({"all": true}))
        .await
        .unwrap_err();
    assert_eq!(held.kind, ErrorKind::LeaseHeld, "{held:?}");

    // Clearing one, then all.
    let cleared = call(
        &server,
        &agent,
        "watchpoint.clear",
        json!({"address": ticks}),
    )
    .await
    .unwrap();
    assert_eq!(cleared["cleared"], json!([ticks]), "{cleared}");
    let cleared = call(&server, &agent, "watchpoint.clear", json!({"all": true}))
        .await
        .unwrap();
    assert_eq!(cleared["cleared"].as_array().unwrap().len(), 3, "{cleared}");
    let list = call(&server, &agent, "watchpoint.list", json!({}))
        .await
        .unwrap();
    assert_eq!(list["free_slots"], 4, "{list}");
    drop(server);
    drop(demo);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fault_catching_can_be_turned_off_at_open() {
    // DEMCR: vector catch bits VC_HARDERR (10) down to VC_CORERESET (0).
    const DEMCR: &str = "0xe000edfc";
    const VECTOR_CATCH: u32 = 0x7F1;
    let read_demcr = async |server: &Server, who: &Arc<ClientInfo>| {
        let r = call(
            server,
            who,
            "mem.read",
            json!({"address": DEMCR, "length": 4, "format": "words"}),
        )
        .await
        .unwrap();
        hex_u32(&r["words"][0])
    };

    let demo = Demo::start(Scenario::Steady);
    let server = Server::new(demo.engine.clone(), ServerConfig::default());
    let agent = agent();
    call(&server, &agent, "session.open", json!({}))
        .await
        .unwrap();
    assert_ne!(
        read_demcr(&server, &agent).await & VECTOR_CATCH,
        0,
        "faults are caught by default"
    );
    call(&server, &agent, "session.close", json!({}))
        .await
        .unwrap();

    call(
        &server,
        &agent,
        "session.open",
        json!({"catch_faults": false}),
    )
    .await
    .unwrap();
    assert_eq!(read_demcr(&server, &agent).await & VECTOR_CATCH, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_riscv_hart_is_debugged_by_register_name_with_64_bit_values() {
    let engine = Engine::new(EngineConfig {
        usb: false,
        ..Default::default()
    });
    let sim = engine.add_riscv_simulator(SimDebugModule::new(vec![SimHart::rv64()]));
    let server = Server::new(engine, ServerConfig::default());
    let agent = agent();

    let opened = call(&server, &agent, "session.open", json!({"connect": "halt"}))
        .await
        .unwrap();
    assert_eq!(opened["state"]["run"], "halted", "{opened}");
    let chip = call(&server, &agent, "chip.info", json!({})).await.unwrap();
    assert_eq!(chip["cores"][0]["arch"], "rv64", "{chip}");
    assert_eq!(chip["debug"]["breakpoints"], 4, "{chip}");

    let written = call(
        &server,
        &agent,
        "core.write_register",
        json!({"name": "a0", "value": "0x123456789abcdef0"}),
    )
    .await
    .unwrap();
    assert_eq!(written["new"], "0x123456789abcdef0", "{written}");
    assert_eq!(
        sim.module.lock().unwrap().hart(0).gprs[10],
        0x1234_5678_9ABC_DEF0
    );
    let regs = call(
        &server,
        &agent,
        "core.registers",
        json!({"names": ["a0", "pc", "mstatus"]}),
    )
    .await
    .unwrap();
    assert_eq!(
        regs["registers"][0]["value"], "0x123456789abcdef0",
        "{regs}"
    );
    assert_eq!(regs["registers"][1]["value"], "0x80000000", "{regs}");

    // A Cortex-M register name is refused with the hart's own names as the hint.
    let e = call(
        &server,
        &agent,
        "core.registers",
        json!({"names": ["primask2"]}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidParams, "{e:?}");
    assert!(e.hint.unwrap_or_default().contains("ABI name"));

    // Memory through the system bus.
    call(
        &server,
        &agent,
        "mem.write",
        json!({"address": "0x80000040", "hex": "01020304"}),
    )
    .await
    .unwrap();
    assert_eq!(
        sim.module
            .lock()
            .unwrap()
            .read_memory(0x8000_0040, 4)
            .unwrap(),
        [1, 2, 3, 4]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_riscv_hart_shows_its_call_stack_and_locals() {
    // The dseg-sym test firmware built for RISC-V, stopped where ratio() is called with a
    // zero divisor: its image in flash, the snapshot's RAM and registers on the hart.
    let elf = fixture("firmware-riscv.elf");
    let snapshot: Value =
        serde_json::from_slice(&std::fs::read(fixture("snapshot-riscv.json")).unwrap()).unwrap();
    let mut module = SimDebugModule::new(vec![SimHart::rv32()])
        .with_memory(0, 0x8_0000)
        .with_memory(0x2000_0000, 0x2_0000);
    for segment in dseg_sym::Symbols::load(&elf).unwrap().summary().segments {
        assert!(module.write_memory(segment.address, &segment.data));
    }
    for region in snapshot["memory"].as_array().unwrap() {
        let text = region["hex"].as_str().unwrap();
        let bytes: Vec<u8> = (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect();
        assert!(module.write_memory(u64::from(hex_u32(&region["address"])), &bytes));
    }
    let abi = [
        "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4",
        "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
        "t5", "t6",
    ];
    let regs = &snapshot["registers"];
    let hart = module.hart_mut(0);
    for (i, name) in abi.iter().enumerate().skip(1) {
        hart.gprs[i] = u64::from(hex_u32(&regs[*name]));
    }
    hart.pc = u64::from(hex_u32(&regs["pc"]));

    let engine = Engine::new(EngineConfig {
        usb: false,
        ..Default::default()
    });
    let sim = engine.add_riscv_simulator(module);
    let server = Server::new(engine, ServerConfig::default());
    let agent = agent();
    let opened = call(
        &server,
        &agent,
        "session.open",
        json!({"connect": "halt", "image": elf.to_string_lossy()}),
    )
    .await
    .unwrap();
    assert_eq!(opened["state"]["pc"]["function"], "ratio", "{opened}");

    let bt = call(&server, &agent, "core.backtrace", json!({"locals": true}))
        .await
        .unwrap();
    let frames: Vec<&str> = bt["frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["location"]["function"].as_str().unwrap_or("?"))
        .collect();
    assert_eq!(
        frames,
        ["ratio", "motor_step", "main", "Reset_Handler"],
        "{bt}"
    );
    assert_eq!(bt["frames"][1]["location"]["line"], 53, "{bt}");

    let b = call(&server, &agent, "var.inspect", json!({"expression": "b"}))
        .await
        .unwrap();
    assert_eq!(b["value"], 0, "{b}");
    let speed = call(
        &server,
        &agent,
        "var.inspect",
        json!({"expression": "motor->speed", "frame": 1}),
    )
    .await
    .unwrap();
    let global = call(
        &server,
        &agent,
        "var.inspect",
        json!({"expression": "g_motor.speed"}),
    )
    .await
    .unwrap();
    assert_eq!(speed["value"], global["value"], "{speed}");

    // A variable kept in a register is written through that register.
    call(
        &server,
        &agent,
        "var.set",
        json!({"expression": "b", "value": 3}),
    )
    .await
    .unwrap();
    assert_eq!(sim.module.lock().unwrap().hart(0).gprs[11], 3);
}
