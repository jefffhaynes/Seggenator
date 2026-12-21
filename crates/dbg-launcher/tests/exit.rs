//! The launcher returns once `dbg app` exits, even while a program `dbg app` started
//! still holds the write end of the pipe the launcher reads `dbg app`'s output from.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::time::{Duration, Instant};

#[test]
fn the_launcher_returns_when_dbg_app_exits_though_its_output_pipe_stays_open() {
    let dir = std::env::temp_dir().join(format!("dbg-launcher-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // The launcher runs the `dbg` beside itself: a stand-in that leaves a program running
    // with its standard error, says something and fails.
    let launcher = dir.join("dbg-app");
    std::fs::copy(env!("CARGO_BIN_EXE_dbg-app"), &launcher).unwrap();
    let dbg = dir.join("dbg");
    std::fs::write(
        &dbg,
        "#!/bin/sh\n/bin/sleep 30 &\necho 'dbg app: no browser' >&2\nexit 3\n",
    )
    .unwrap();
    std::fs::set_permissions(&dbg, std::fs::Permissions::from_mode(0o755)).unwrap();

    let started = Instant::now();
    let status = Command::new(&launcher)
        // No notify-send to find, and the log in the test's own folder: macOS keeps dbg's
        // state under $HOME/Library/Application Support, other systems under
        // $XDG_STATE_HOME.
        .env("PATH", &dir)
        .env("HOME", dir.join("home"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .status()
        .unwrap();
    let took = started.elapsed();
    let log_path = if cfg!(target_os = "macos") {
        dir.join("home/Library/Application Support/dbg/app.log")
    } else {
        dir.join("state/dbg/app.log")
    };
    let log = std::fs::read_to_string(log_path).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(!status.success());
    assert!(took < Duration::from_secs(15), "took {took:?}");
    assert!(log.contains("dbg app: no browser"), "{log:?}");
}
