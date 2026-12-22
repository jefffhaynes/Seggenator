//! `dseg-app`: opens the debugger's app (`dseg app`) from a desktop shortcut, a Start menu
//! entry or a macOS app bundle.
//!
//! `dseg` is a console program, so a shortcut that starts it on Windows also opens a console
//! window, and a shortcut gives nobody a terminal to press Ctrl+C in. This launcher is a GUI
//! program on Windows. It runs `dseg app --exit-when-closed` with no console window, passing
//! its own arguments on, so the app stops once its pages are closed. It writes what
//! `dseg app` prints to `app.log` in dseg's per-user state folder, and if `dseg app` fails it
//! shows the error in a message box (Windows), an alert (macOS) or a desktop notification
//! (Linux, when `notify-send` is installed).
//!
//! It runs the `dseg` beside itself when there is one, and otherwise the one on the PATH.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How many of the last lines `dseg app` printed go into the error message.
const TAIL_LINES: usize = 12;

/// How long, after `dseg app` exits, the launcher waits for the rest of its output.
const DRAIN_TIME: Duration = Duration::from_secs(2);

fn main() -> ExitCode {
    let log_path = state_dir().join("app.log");
    let mut log = std::fs::create_dir_all(state_dir())
        .ok()
        .and_then(|()| File::create(&log_path).ok());
    let dseg = find_dseg();

    let mut command = Command::new(&dseg);
    command
        .arg("app")
        .arg("--exit-when-closed")
        .args(std::env::args_os().skip(1))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            report(&format!(
                "Cannot start {}: {e}\n\nReinstall dseg, or put dseg on the PATH.",
                dseg.display()
            ));
            return ExitCode::FAILURE;
        }
    };

    // `dseg app` prints its progress and errors on stderr. A thread copies every line to the
    // log as it comes and passes it on, so that the last few can go into the error
    // message. The launcher waits for `dseg app` itself rather than for the end of the
    // pipe: a program `dseg app` started that holds on to the pipe's write end (such as a
    // browser it opened, or on Windows any child that inherited the handle) would keep the
    // pipe open long after `dseg app` exits. Once it has exited, what is still in the pipe
    // has a moment to arrive.
    let (lines_tx, lines_rx) = mpsc::channel::<String>();
    let _reader = child.stderr.take().map(move |stderr| {
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Some(file) = log.as_mut() {
                    let _ = writeln!(file, "{line}");
                }
                eprintln!("{line}");
                let _ = lines_tx.send(line);
            }
        })
    });
    let status = child.wait();
    let mut tail = VecDeque::with_capacity(TAIL_LINES);
    let deadline = Instant::now() + DRAIN_TIME;
    // Ends when the pipe closes (the reader thread drops the sender) or at the deadline.
    while let Ok(line) = lines_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if tail.len() == TAIL_LINES {
            tail.pop_front();
        }
        tail.push_back(line);
    }

    match status {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        // No exit code means a signal stopped it, such as at logout: nothing to report.
        Ok(status) if status.code().is_none() => ExitCode::FAILURE,
        Ok(status) => {
            let output = Vec::from(tail).join("\n");
            report(&format!(
                "dseg app stopped with an error ({status}).\n\n{output}\n\nThe whole output is in {}.",
                log_path.display()
            ));
            ExitCode::FAILURE
        }
        Err(e) => {
            report(&format!("Lost track of dseg app: {e}"));
            ExitCode::FAILURE
        }
    }
}

/// The `dseg` executable beside this one, or plain `dseg` to find it on the PATH.
fn find_dseg() -> PathBuf {
    let name = format!("dseg{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(&name)))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// dseg's per-user state folder, the one `dseg app` keeps its window's browser profile in.
fn state_dir() -> PathBuf {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        if let Some(local) = var("LOCALAPPDATA") {
            return local.join("dseg");
        }
    } else if cfg!(target_os = "macos") {
        if let Some(home) = var("HOME") {
            return home.join("Library/Application Support/dseg");
        }
    } else if let Some(state) = var("XDG_STATE_HOME") {
        return state.join("dseg");
    } else if let Some(home) = var("HOME") {
        return home.join(".local/state/dseg");
    }
    std::env::temp_dir().join("dseg")
}

/// Tells the person what went wrong, in the way the desktop offers.
fn report(message: &str) {
    eprintln!("dseg-app: {message}");
    show(message);
}

#[cfg(windows)]
fn show(message: &str) {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            window: *mut c_void,
            text: *const u16,
            caption: *const u16,
            kind: u32,
        ) -> i32;
    }
    const MB_ICONERROR: u32 = 0x10;

    let wide = |s: &str| {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    };
    let text = wide(message);
    let caption = wide("dseg");
    // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the call, and a
    // null owner window is allowed.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_ICONERROR,
        );
    }
}

#[cfg(target_os = "macos")]
fn show(message: &str) {
    // The message is passed as an argument rather than spliced into the script, so nothing
    // in it is read as AppleScript.
    let _ = Command::new("osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            "display alert \"dseg\" message (item 1 of argv) as critical",
            "-e",
            "end run",
            "--",
            message,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(any(windows, target_os = "macos")))]
fn show(message: &str) {
    if !on_path("notify-send") {
        return;
    }
    // notify-send reads a little markup in the body; plain text needs these escaped.
    let body = message
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let _ = Command::new("notify-send")
        .args(["--app-name=dseg", "--icon=dseg", "dseg app", &body])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(any(windows, target_os = "macos")))]
fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn dseg_is_looked_up_on_the_path_when_not_beside_the_launcher() {
        // The test binary lives in target/<profile>/deps, where no dseg is built.
        let found = find_dseg();
        let name = format!("dseg{}", std::env::consts::EXE_SUFFIX);
        assert!(found == Path::new(&name) || found.ends_with(&name));
    }
}
