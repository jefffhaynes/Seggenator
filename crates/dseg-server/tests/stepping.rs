//! Source stepping, breakpoints in files that share a name, and enum values, on the
//! simulator running the firmware in `fixture/stepping.c`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dseg_api::{Api, ApiError, Call, ClientInfo, ClientKind};
use dseg_engine::sim::{RunMode, SimTarget};
use dseg_engine::{Engine, EngineConfig, FlashImage, Simulator};
use dseg_server::{Server, ServerConfig};
use serde_json::{Value, json};

/// The firmware's builds: not optimized, and optimized for size.
const BUILDS: [&str; 2] = ["stepping-O0.elf", "stepping-Os.elf"];

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixture")
        .join(name)
}

/// The line of `stepping.c` that holds the comment `marker`.
fn line(marker: &str) -> u64 {
    let source = std::fs::read_to_string(fixture("stepping.c")).unwrap();
    let mut lines = (1..)
        .zip(source.lines())
        .filter(|(_, l)| l.contains(&format!("/* {marker} */")));
    let (number, _) = lines
        .next()
        .unwrap_or_else(|| panic!("no line marked {marker:?}"));
    assert!(lines.next().is_none(), "two lines marked {marker:?}");
    number
}

/// A simulated board and a client of its debug server.
struct Board {
    server: Server,
    agent: Arc<ClientInfo>,
}

impl Board {
    /// A server with one simulated target, and no session yet.
    fn with(target: SimTarget) -> (Board, Simulator) {
        let engine = Engine::new(EngineConfig {
            usb: false,
            ..Default::default()
        });
        let simulator = engine.add_simulator(target);
        let server = Server::new(
            engine,
            ServerConfig {
                rtt: false,
                ..Default::default()
            },
        );
        let agent = Arc::new(ClientInfo::new(1, "test-agent", ClientKind::Agent));
        (Board { server, agent }, simulator)
    }

    /// A board running one build of the firmware, halted at the start of `main`.
    async fn start(build: &str) -> Board {
        let mut target = SimTarget::new();
        target.run_mode = RunMode::Execute;
        let elf = fixture(build);
        let image = FlashImage::from_elf(&std::fs::read(&elf).unwrap()).unwrap();
        for s in &image.segments {
            target.poke_bytes(u32::try_from(s.address).unwrap(), &s.data);
        }
        let (board, _) = Board::with(target);
        let image = elf.display().to_string();
        board.call("session.open", json!({"image": image})).await;
        board.call("core.reset", json!({"mode": "halt"})).await;
        board.run_to("main").await;
        board
    }

    async fn try_call(&self, method: &str, params: Value) -> Result<Value, ApiError> {
        let call = Call::json(self.agent.clone(), method, params)?;
        self.server.call(call).await
    }

    async fn call(&self, method: &str, params: Value) -> Value {
        match self.try_call(method, params).await {
            Ok(v) => v,
            Err(e) => panic!("{method}: {e:?}"),
        }
    }

    async fn run_to(&self, location: &str) {
        let ran = self
            .call(
                "core.run_until",
                json!({"until": [{"breakpoint": location}], "timeout_ms": 5000}),
            )
            .await;
        assert_eq!(ran["stopped_by"], "breakpoint", "{ran}");
    }

    /// Runs to a line, unless the core is halted on it already.
    async fn run_to_line(&self, marker: &str) {
        let status = self.call("session.status", json!({})).await;
        if status["state"]["pc"]["line"] != line(marker) {
            self.run_to(&format!("stepping.c:{}", line(marker))).await;
        }
    }

    /// Steps, and returns the function and line the core stopped in.
    async fn step(&self, mode: &str) -> (String, u64) {
        let stepped = self.call("core.step", json!({"mode": mode})).await;
        let to = &stepped["to"];
        (
            to["function"].as_str().unwrap_or_default().to_owned(),
            to["line"].as_u64().unwrap_or_default(),
        )
    }

    async fn expect(&self, mode: &str, function: &str, marker: &str) {
        let at = self.step(mode).await;
        assert_eq!(at, (function.to_owned(), line(marker)), "step {mode}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn step_over_runs_a_whole_call_and_stops_on_the_next_line() {
    for build in BUILDS {
        println!("{build}");
        let board = Board::start(build).await;
        board.run_to_line("main: leaf call").await;
        for next in [
            "main: leaf_void call",
            "main: recurse call",
            "main: tail_caller call",
            "main: choose call",
            "main: motor call",
            "main: heater call",
            "main: loop",
        ] {
            board.expect("over", "main", next).await;
        }
        let breakpoints = board.call("breakpoint.list", json!({})).await;
        assert_eq!(
            breakpoints["free_slots"], breakpoints["hardware_slots"],
            "no temporary breakpoint is left: {breakpoints}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn step_over_a_recursive_call_returns_to_the_same_call() {
    for build in BUILDS {
        println!("{build}");
        let board = Board::start(build).await;
        board.run_to_line("recurse: call").await;
        let before = board.call("var.inspect", json!({"expression": "n"})).await;
        assert_eq!(before["value"], 3, "{before}");
        board
            .expect("over", "recurse", "recurse: after the call")
            .await;
        let trace = board.call("core.backtrace", json!({})).await;
        assert_eq!(
            trace["frames"][1]["location"]["function"], "main",
            "the outermost call finished its line: {trace}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn step_into_stops_on_the_first_line_of_the_function() {
    let board = Board::start("stepping-O0.elf").await;
    board.run_to_line("main: leaf call").await;
    board.expect("into", "leaf", "leaf: first line").await;
    let x = board.call("var.inspect", json!({"expression": "x"})).await;
    assert_eq!(x["value"], 1, "the argument is in place: {x}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn step_out_returns_to_the_caller_from_anywhere_in_a_function() {
    for build in BUILDS {
        println!("{build}");
        let board = Board::start(build).await;
        // At a function's first instruction, before it has a stack frame.
        let leaf = board.call("sym.lookup", json!({"query": "leaf"})).await;
        let entry = leaf["matches"][0]["location"]["address"].as_str().unwrap();
        board.run_to(entry).await;
        board.expect("out", "main", "main: leaf call").await;
        // In a function that never makes one, when optimized.
        board.run_to("leaf_void").await;
        let at = board.step("out").await;
        assert_eq!(at.0, "main");
        // In the outer of several recursive calls that return to the same place.
        board.run_to("recurse").await;
        board.expect("out", "main", "main: recurse call").await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stepping_follows_a_tail_call_and_a_switch_helper() {
    for build in BUILDS {
        println!("{build}");
        let board = Board::start(build).await;
        board.run_to_line("tail_caller: tail call").await;
        assert_eq!(board.step("into").await.0, "tail_target");
        board.run_to_line("choose: switch").await;
        // Skip what the build puts on the switch line before the jump.
        let mut at = board.step("over").await;
        if at.1 == line("choose: switch") {
            at = board.step("over").await;
        }
        assert_eq!(at, ("choose".to_owned(), line("choose: case 2")));
    }
    // Over a tail call: the function's caller is where it returns.
    let board = Board::start("stepping-Os.elf").await;
    board.run_to_line("tail_caller: tail call").await;
    assert_eq!(board.step("over").await.0, "main");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_breakpoint_set_where_a_run_waits_outlives_the_run() {
    // In this run mode the core stays running until the test moves it.
    let (board, simulator) = Board::with(SimTarget::new());
    let board = Arc::new(board);
    board.call("session.open", json!({})).await;
    let run = |timeout_ms: u32| {
        let board = board.clone();
        let params = json!({"until": [{"breakpoint": "0x200"}], "timeout_ms": timeout_ms});
        tokio::spawn(async move { board.call("core.run_until", params).await })
    };

    let waiting = run(600);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let set = board
        .call("breakpoint.set", json!({"location": "0x200"}))
        .await;
    assert_eq!(waiting.await.unwrap()["stopped_by"], "timeout");

    let list = board.call("breakpoint.list", json!({})).await;
    assert_eq!(list["breakpoints"][0]["breakpoint"], set["breakpoint"]);
    assert_eq!(
        list["hardware_slots"].as_u64().unwrap() - list["free_slots"].as_u64().unwrap(),
        1,
        "the listed breakpoint is in the hardware: {list}"
    );
    assert!(
        simulator.sim.lock().execute_to(0x200),
        "the breakpoint stops the core"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enumerators_with_the_top_bit_set_read_and_write_by_name() {
    for build in BUILDS {
        println!("{build}");
        let board = Board::start(build).await;
        for (name, before, enumerator, bytes) in [
            ("g_irq", "CRS_IRQn (144)", "NMI_IRQn", "f2ff"),
            ("g_irq", "NMI_IRQn (-14)", "CRS_IRQn", "9000"),
            ("g_status", "BUSY (200)", "FAILED", "e803"),
            ("g_status", "FAILED (1000)", "BUSY", "c800"),
            ("g_block", "BLOCK_LARGE (40000)", "BLOCK_HUGE", "a0860100"),
            ("g_block", "BLOCK_HUGE (100000)", "BLOCK_LARGE", "409c0000"),
        ] {
            let read = board.call("var.inspect", json!({"expression": name})).await;
            assert_eq!(read["value"], before, "{name}");
            board
                .call("var.set", json!({"expression": name, "value": enumerator}))
                .await;
            let raw = board
                .call("mem.read", json!({"symbol": name, "format": "hex"}))
                .await;
            assert_eq!(raw["data"], bytes, "{name} = {enumerator}: {raw}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_that_share_a_name_have_locations_that_tell_them_apart() {
    let board = Board::start("stepping-O0.elf").await;
    for (function, file) in [
        ("motor_update", "motor/pid.c"),
        ("heater_update", "heater/pid.c"),
    ] {
        board.run_to(function).await;
        let status = board.call("session.status", json!({})).await;
        let at = &status["state"]["pc"];
        assert_eq!(at["file"], file);
        // The name and line of a location set a breakpoint in that file.
        let location = format!("{file}:{}", at["line"]);
        let set = board
            .call("breakpoint.set", json!({"location": location}))
            .await;
        assert_eq!(set["location"]["function"], function, "{set}");
        assert_eq!(set["location"]["file"], file);
    }
}
