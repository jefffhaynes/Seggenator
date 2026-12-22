//! `dseg`: command line tool for the open debug probe ecosystem.

use std::process::ExitCode;

mod app;
mod gdb;
mod rtt;
mod server;

use clap::{Parser, Subcommand};
use dseg_core::discovery::{self, UsbDevice};
use serde_json::json;

#[derive(Debug, Parser)]
#[command(
    name = "dseg",
    version,
    about = "Debug Server for Embedded Gear: open debug probe tooling"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List USB devices, recognised debug probes and lab hardware first.
    List {
        /// Show only recognised debug probes.
        #[arg(long)]
        probes: bool,
        /// Print JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Live RTT on every channel, recorded and searchable.
    Rtt(Box<rtt::RttArgs>),
    /// Run the debug server, which owns the probes and serves the API to every client.
    Daemon(server::DaemonArgs),
    /// Make one API call through the debug server, starting it if needed.
    Call(server::CallArgs),
    /// List or answer requests for a person's confirmation.
    Confirm(server::ConfirmArgs),
    /// Print the API's JSON schema, or list its methods.
    Schema(server::SchemaArgs),
    /// Serve MCP on stdin and stdout for an AI agent, through the debug server.
    Mcp(server::McpArgs),
    /// Serve GDB and IDEs on a TCP port, through the debug server.
    Gdb(Box<gdb::GdbArgs>),
    /// Open the debugger's app: console, debug views and probes in a window.
    App(Box<app::AppArgs>),
}

fn main() -> ExitCode {
    quiet_broken_pipe();
    keep_standard_handles_out_of_children();
    let cli = Cli::parse();
    let result = match cli.command {
        Command::List { probes, json } => list(probes, json)
            .map(|()| ExitCode::SUCCESS)
            .map_err(|e| e.to_string()),
        Command::Rtt(args) => rtt::run(*args),
        Command::Daemon(args) => server::daemon(args),
        Command::Call(args) => server::call(args),
        Command::Confirm(args) => server::confirm(args),
        Command::Schema(args) => server::schema(args),
        Command::Mcp(args) => server::mcp(args),
        Command::Gdb(args) => gdb::run(*args),
        Command::App(args) => app::run(*args),
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("dseg: {e}");
            ExitCode::FAILURE
        }
    }
}

fn list(probes_only: bool, as_json: bool) -> dseg_core::Result<()> {
    let devices: Vec<UsbDevice> = discovery::list_usb_devices()?
        .into_iter()
        .filter(|d| !probes_only || d.is_debug_probe())
        .collect();

    if as_json {
        let entries: Vec<_> = devices.iter().map(device_json).collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&entries).expect("JSON values serialize")
        );
        return Ok(());
    }

    if devices.is_empty() {
        println!(
            "{}",
            if probes_only {
                "No debug probes found."
            } else {
                "No USB devices found."
            }
        );
        return Ok(());
    }
    println!(
        "{:<10} {:<9}  {:<20} {:<16} DESCRIPTION",
        "LOCATION", "VID:PID", "SERIAL", "KIND"
    );
    for d in &devices {
        let kind = d.known.map_or("-", |k| k.kind.as_str());
        let description = match (d.known, d.product.as_deref()) {
            (Some(k), Some(p)) if !k.name.contains(p) && !p.contains(k.name) => {
                format!("{} ({p})", k.name)
            }
            (Some(k), _) => k.name.to_owned(),
            (None, Some(p)) => p.to_owned(),
            (None, None) => "-".to_owned(),
        };
        println!(
            "{:<10} {:04x}:{:04x}  {:<20} {:<16} {}",
            d.location,
            d.vendor_id,
            d.product_id,
            d.serial_number.as_deref().unwrap_or("-"),
            kind,
            description
        );
    }
    Ok(())
}

fn device_json(d: &UsbDevice) -> serde_json::Value {
    json!({
        "location": d.location,
        "vendor_id": format!("{:04x}", d.vendor_id),
        "product_id": format!("{:04x}", d.product_id),
        "manufacturer": d.manufacturer,
        "product": d.product,
        "serial_number": d.serial_number,
        "kind": d.known.map(|k| k.kind.as_str()),
        "known_name": d.known.map(|k| k.name),
    })
}

/// Lets output piped into `head` or `less` end quietly when the reader
/// closes the pipe. Rust ignores SIGPIPE, so without this every `println!`
/// after the reader goes away panics with "failed printing to stdout".
fn quiet_broken_pipe() {
    #[cfg(unix)]
    // SAFETY: restoring the default disposition of SIGPIPE at the start of
    // `main`, before any other thread exists, has no memory-safety
    // requirements.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

/// Stops programs that `dseg` starts from holding on to the standard input, output and error
/// it was given, unless they are passed on to them on purpose.
///
/// Windows hands a new process every inheritable handle of the process that starts it, and
/// the handles a parent gives a child for its standard streams are inheritable. So a debug
/// server that `dseg call` starts, which runs on after `dseg call` exits, would otherwise keep
/// the write end of a pipe reading `dseg call`'s output open, and whatever reads that pipe
/// (a script capturing the output, an MCP client, the `dseg-app` launcher) would wait for the
/// end of the output until the debug server exits. Clearing the flag on these three handles
/// does not stop `Stdio::inherit()` from passing them on: the standard library gives each
/// child an inheritable copy of its own.
fn keep_standard_handles_out_of_children() {
    #[cfg(windows)]
    {
        type Handle = *mut std::ffi::c_void;
        const STD_INPUT_HANDLE: u32 = -10i32 as u32;
        const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
        const STD_ERROR_HANDLE: u32 = -12i32 as u32;
        const HANDLE_FLAG_INHERIT: u32 = 0x1;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetStdHandle(which: u32) -> Handle;
            fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
        }
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: GetStdHandle takes no pointers and returns a handle owned by this
            // process, null, or INVALID_HANDLE_VALUE (-1). SetHandleInformation only changes
            // a flag on a valid handle, which is checked first. Its result is ignored: a
            // handle that cannot take the flag is not one a reader is waiting on.
            unsafe {
                let handle = GetStdHandle(which);
                if !handle.is_null() && handle.addr() != usize::MAX {
                    SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn json_uses_hex_ids_and_nulls() {
        let d = UsbDevice {
            vendor_id: 0x1366,
            product_id: 0x1020,
            manufacturer: None,
            product: Some("J-Link".into()),
            serial_number: None,
            location: "1-8".into(),
            known: discovery::identify(0x1366, 0x1020, Some("J-Link")),
        };
        let v = device_json(&d);
        assert_eq!(v["vendor_id"], "1366");
        assert_eq!(v["product_id"], "1020");
        assert_eq!(v["kind"], "debug-probe");
        assert!(v["manufacturer"].is_null());
    }
}
