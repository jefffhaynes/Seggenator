//! The launcher returns once `dseg app` exits, even while a program `dseg app` started
//! still holds the write end of the pipe the launcher reads `dseg app`'s output from.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::time::{Duration, Instant};

#[test]
fn the_launcher_returns_when_dseg_app_exits_though_its_output_pipe_stays_open() {
    let dir = std::env::temp_dir().join(format!("dseg-launcher-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // The launcher runs the `dseg` beside itself: a stand-in that leaves a program running
    // with its standard error, says something and fails.
    let launcher = dir.join("dseg-app");
    std::fs::copy(env!("CARGO_BIN_EXE_dseg-app"), &launcher).unwrap();
    let dseg = dir.join("dseg");
    std::fs::write(
        &dseg,
        "#!/bin/sh\n/bin/sleep 30 &\necho 'dseg app: no browser' >&2\nexit 3\n",
    )
    .unwrap();
    std::fs::set_permissions(&dseg, std::fs::Permissions::from_mode(0o755)).unwrap();

    let started = Instant::now();
    let status = Command::new(&launcher)
        // No notify-send to find, and the log in the test's own folder: macOS keeps dseg's
        // state under $HOME/Library/Application Support, other systems under
        // $XDG_STATE_HOME.
        .env("PATH", &dir)
        .env("HOME", dir.join("home"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .status()
        .unwrap();
    let took = started.elapsed();
    let log_path = if cfg!(target_os = "macos") {
        dir.join("home/Library/Application Support/dseg/app.log")
    } else {
        dir.join("state/dseg/app.log")
    };
    let log = std::fs::read_to_string(log_path).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(!status.success());
    assert!(took < Duration::from_secs(15), "took {took:?}");
    assert!(log.contains("dseg app: no browser"), "{log:?}");
}
