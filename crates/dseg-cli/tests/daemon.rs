//! End-to-end tests of the user-facing commands: a `dseg daemon` on the
//! simulated STM32F407 board, driven by `dseg call`, `dseg schema` and `dseg mcp` as
//! separate processes, the way a person or an agent runs them.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const DSEG: &str = env!("CARGO_BIN_EXE_dseg");

/// A daemon on the simulated demo target, stopped when dropped.
struct Daemon {
    child: Child,
    dir: PathBuf,
    socket: PathBuf,
}

impl Daemon {
    fn start(name: &str) -> Daemon {
        let dir = std::env::temp_dir().join(format!("dseg-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("dsegd.sock");
        let child = Command::new(DSEG)
            .args(["daemon", "--sim", "--no-usb", "--endpoint"])
            .arg(&socket)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        while !socket.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the daemon did not start listening"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Daemon { child, dir, socket }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(DSEG);
        command.env("DSEG_ENDPOINT", &self.socket);
        command
    }

    /// Runs `dseg call <method> <params> --json` and returns the exit status
    /// and the parsed answer, or the error object on failure.
    fn call(&self, method: &str, params: Value) -> (bool, Value) {
        let out = self
            .command()
            .args(["call", method, &params.to_string(), "--json"])
            .output()
            .unwrap();
        (out.status.success(), parse(&out))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // SIGTERM lets the daemon close its sessions and remove its files; kill it only
        // if it does not exit.
        // SAFETY: sending a signal to a child process this test started.
        unsafe {
            libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM);
        }
        let started = Instant::now();
        while self.child.try_wait().ok().flatten().is_none() {
            if started.elapsed() > Duration::from_secs(10) {
                let _ = self.child.kill();
                let _ = self.child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn parse(out: &Output) -> Value {
    let text = if out.stdout.is_empty() {
        &out.stderr
    } else {
        &out.stdout
    };
    serde_json::from_slice(text).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

#[test]
fn call_reports_answers_errors_and_confirmations_as_json() {
    let daemon = Daemon::start("call");

    let (ok, probes) = daemon.call("probe.list", json!({}));
    assert!(ok, "{probes}");
    assert_eq!(probes["probes"][0]["probe"], "probe:sim-0");

    let (ok, opened) = daemon.call("session.open", json!({}));
    assert!(ok, "{opened}");
    assert_eq!(opened["session"], "ses:1");

    let (ok, halted) = daemon.call("core.halt", json!({}));
    assert!(ok, "{halted}");
    assert_eq!(halted["state"]["run"], "halted");

    // A failed call exits non-zero and prints the error with its hint.
    let (ok, error) = daemon.call("core.halt", json!({"core": 3}));
    assert!(!ok);
    assert_eq!(error["error"]["kind"], "invalid_params");
    assert!(error["error"]["hint"].as_str().unwrap().contains("core"));

    let (ok, error) = daemon.call("no.such.method", json!({}));
    assert!(!ok);
    assert_eq!(error["error"]["kind"], "method_not_found");

    // Writing the guarded option bytes waits for a person's confirmation,
    // which `dseg confirm` refuses to give without a terminal.
    let (ok, error) = daemon.call("mem.write", json!({"address": "0x1fffc000", "hex": "a5"}));
    assert!(!ok);
    assert_eq!(error["error"]["kind"], "confirmation_required");
    let confirmation = error["error"]["details"]["confirmation"]
        .as_str()
        .unwrap()
        .to_owned();
    let out = daemon
        .command()
        .args(["confirm", &confirmation])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("interactive terminal"));

    // Parameters can come from stdin.
    let mut child = daemon
        .command()
        .args(["call", "mem.read", "-", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"address": "0x20000400", "length": 10}"#)
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let read = parse(&out);
    assert!(
        read["data"].as_str().unwrap().contains("SEGGER RTT"),
        "{read}"
    );

    let (ok, closed) = daemon.call("session.close", json!({}));
    assert!(ok, "{closed}");
}

#[test]
fn schema_lists_every_method_and_describes_one() {
    let daemon = Daemon::start("schema");
    let out = daemon
        .command()
        .args(["schema", "--list"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let list = String::from_utf8(out.stdout).unwrap();
    assert_eq!(list.lines().count(), dseg_api_method_count(&daemon));
    assert!(list.contains("core.run_until"));

    let out = daemon
        .command()
        .args(["schema", "--method", "core.run_until"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let schema = parse(&out);
    assert_eq!(schema["name"], "core.run_until");
    assert!(schema["params"]["properties"]["until"].is_object());
}

fn dseg_api_method_count(daemon: &Daemon) -> usize {
    let (ok, described) = daemon.call("api.describe", json!({}));
    assert!(ok, "{described}");
    described["methods"].as_array().unwrap().len()
}

#[test]
fn mcp_serves_tools_that_reach_the_daemon() {
    let daemon = Daemon::start("mcp");
    let mut child = daemon
        .command()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |id: u64, method: &str, params: Value| -> Value {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{request}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["id"], id, "{answer}");
        answer
    };

    let init = ask(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test-agent", "version": "0"}
        }),
    );
    assert!(init["result"]["instructions"].is_string(), "{init}");

    let tools = ask(2, "tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"run_until"), "{names:?}");

    let opened = ask(
        3,
        "tools/call",
        json!({"name": "session_open", "arguments": {}}),
    );
    assert_ne!(opened["result"]["isError"], true, "{opened}");

    // The demo firmware logs motor telemetry over RTT; waiting for it
    // through MCP exercises a long call end to end.
    let ran = ask(
        4,
        "tools/call",
        json!({
            "name": "run_until",
            "arguments": {"until": [{"rtt": {"match": "rpm=", "halt": true}}], "timeout_ms": 5000}
        }),
    );
    assert_ne!(ran["result"]["isError"], true, "{ran}");
    let text = ran["result"]["content"][0]["text"].as_str().unwrap();
    let outcome: Value = serde_json::from_str(text).unwrap();
    assert_eq!(outcome["stopped_by"], "rtt", "{outcome}");
    assert_eq!(outcome["state"]["run"], "halted");
    // The agent holds the lease now, and is not told about itself.
    assert!(outcome["state"].get("controlled_by").is_none(), "{outcome}");
    let (ok, status) = daemon.call("lease.status", json!({}));
    assert!(ok, "{status}");
    assert_eq!(status["holder"], "test-agent (agent)");

    drop(stdin);
    let _ = child.wait();
    assert!(Path::new(&daemon.socket).exists());
}

/// A copy of `dseg` in a folder of its own, and the debug servers its commands start there.
struct Installed {
    dir: PathBuf,
}

impl Installed {
    fn new(name: &str) -> Installed {
        let dir = std::env::temp_dir().join(format!("dseg-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let installed = Installed { dir };
        installed.install();
        installed
    }

    fn program(&self) -> PathBuf {
        self.dir.join("dseg")
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("dsegd.sock")
    }

    /// Puts a new copy of `dseg` in place of the one there, as an installer does.
    fn install(&self) {
        let new = self.dir.join("dseg.new");
        std::fs::copy(DSEG, &new).unwrap();
        // The copy may have the original's modification time; an update has its own.
        std::fs::File::options()
            .write(true)
            .open(&new)
            .unwrap()
            .set_modified(std::time::SystemTime::now())
            .unwrap();
        std::fs::rename(&new, self.program()).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(self.program())
            .env("DSEG_ENDPOINT", self.socket())
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// Whether the debug server that answers runs an older program than the installed one,
    /// and what `dseg call` said beside its answer.
    fn outdated(&self) -> (bool, String) {
        let out = self.run(&["call", "api.describe", "--json"]);
        let about = parse(&out);
        assert!(out.status.success(), "{about}");
        (
            about["outdated"] == true,
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        let _ = self.run(&["daemon", "--stop"]);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn updating_dseg_replaces_the_debug_server_left_running_once_nothing_uses_it() {
    let dseg = Installed::new("update");
    let (outdated, said) = dseg.outdated();
    assert!(!outdated && said.is_empty(), "{said}");
    // Nothing changed, so the server stays.
    let (outdated, said) = dseg.outdated();
    assert!(!outdated && said.is_empty(), "{said}");

    // A program connected to the old server, such as the app, keeps it running.
    let app = std::os::unix::net::UnixStream::connect(dseg.socket()).unwrap();
    dseg.install();
    let (outdated, said) = dseg.outdated();
    assert!(outdated, "{said}");
    assert!(
        said.contains("one other connected client") && said.contains("dseg daemon --stop"),
        "{said}"
    );
    let out = dseg.run(&["daemon", "--stop"]);
    assert!(!out.status.success(), "{out:?}");

    drop(app);
    let started = Instant::now();
    let said = loop {
        let (outdated, said) = dseg.outdated();
        if !outdated {
            break said;
        }
        // The server notices the closed connection a moment later.
        assert!(started.elapsed() < Duration::from_secs(10), "{said}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(said.contains("stopped a debug server"), "{said}");

    let out = dseg.run(&["daemon", "--stop"]);
    assert!(out.status.success(), "{out:?}");
    assert!(!dseg.socket().exists());
    let out = dseg.run(&["call", "api.describe", "--no-start"]);
    assert!(!out.status.success(), "the server is gone: {out:?}");
}

#[test]
fn a_debug_server_started_by_hand_is_not_replaced() {
    let dseg = Installed::new("by-hand");
    let mut child = Command::new(dseg.program())
        .args(["daemon", "--no-usb", "--endpoint"])
        .arg(dseg.socket())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !dseg.socket().exists() {
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    }
    dseg.install();
    let (outdated, said) = dseg.outdated();
    assert!(outdated && said.contains("started by hand"), "{said}");
    let out = dseg.run(&["daemon", "--stop"]);
    assert!(out.status.success(), "{out:?}");
    assert!(child.wait().unwrap().success());
}
