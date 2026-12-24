//! Bring-up checks for a probe-hs board, straight over CMSIS-DAP: its identity, the
//! voltages it measures, target power, the status LED, and an SWD connection that reads a
//! target's `DPIDR`.
//!
//! It drives the probe's CMSIS-DAP v2 interface with dseg-core's own driver and nothing
//! above it (no debug server, no chip support), so a failure here points at the probe,
//! its firmware or the wiring rather than at the layers above. probe-hs's vendor commands
//! (`0x80` target power, `0x81` voltages, `0x82` bootloader, `0x83` SWD sampling point)
//! are described in `firmware/probe-hs/src/dap.rs`.
//!
//! ```text
//! cargo run -p dseg-core --example probe-hs-check                  identity and voltages
//! cargo run -p dseg-core --example probe-hs-check -- led on         status LED on (or off)
//! cargo run -p dseg-core --example probe-hs-check -- power on       3.3 V target power on (or off)
//! cargo run -p dseg-core --example probe-hs-check -- dpidr [kHz]    SWD connect and DPIDR read
//! cargo run -p dseg-core --example probe-hs-check -- bootloader     restart into the DFU bootloader
//! ```
//!
//! `--serial <serial>` picks one probe when several are plugged in. The `dpidr` check runs
//! at 1000 kHz unless given a clock. At the fastest one, 36 MHz, the firmware has two sampling
//! points for SWD reads, and the check tries both, because which of them works depends on the
//! round trip through the probe, the cable and the target.

use std::process::ExitCode;

use dseg_core::adi::DpIdr;
use dseg_core::cmsis_dap::{CmsisDap, DapTransport, info};
use dseg_core::proto::{TransferOp, Wire};
use dseg_core::usb_dap::UsbDap;
use dseg_core::{Probe, Result};

/// The pid.codes test IDs that probe-hs's application enumerates with. (Its bootloader is
/// `1209:0002`, which dfu-util talks to.)
const VID: u16 = 0x1209;
const PID: u16 = 0x0001;

/// probe-hs vendor commands.
const VENDOR_TARGET_POWER: u8 = 0x80;
const VENDOR_VOLTAGES: u8 = 0x81;
const VENDOR_BOOTLOADER: u8 = 0x82;
const VENDOR_SWD_SAMPLE_LATE: u8 = 0x83;

/// The SWD clock for `dpidr` when none is given: slow enough for any wiring.
const DEFAULT_KHZ: u32 = 1_000;

/// What to do, from the command line.
#[derive(Clone, Copy, Debug)]
enum Command {
    Identity,
    Led(bool),
    Power(bool),
    Dpidr(u32),
    Bootloader,
}

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let serial = match args.iter().position(|a| a == "--serial") {
        Some(i) if i + 1 < args.len() => {
            let s = args.remove(i + 1);
            args.remove(i);
            Some(s)
        }
        Some(_) => return usage("--serial needs a serial number"),
        None => None,
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let command = match parse(&args) {
        Ok(command) => command,
        Err(problem) => return usage(problem),
    };

    let mut dap = match UsbDap::open(VID, PID, serial.as_deref()).and_then(CmsisDap::new) {
        Ok(dap) => dap,
        Err(e) => {
            eprintln!("no probe-hs to talk to: {e}");
            eprintln!(
                "If `dfu-util -l` lists \"probe-hs bootloader\", the probe is in its bootloader, \
                 which has no CMSIS-DAP interface: load the application, or unplug and replug \
                 the probe without holding BOOT."
            );
            return ExitCode::FAILURE;
        }
    };
    match run(&mut dap, command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("failed: {e}");
            ExitCode::FAILURE
        }
    }
}

fn parse(args: &[&str]) -> std::result::Result<Command, &'static str> {
    Ok(match args {
        [] => Command::Identity,
        ["led", state] => Command::Led(on_off(state).ok_or("led takes on or off")?),
        ["power", state] => Command::Power(on_off(state).ok_or("power takes on or off")?),
        ["dpidr"] => Command::Dpidr(DEFAULT_KHZ),
        ["dpidr", khz] => match khz.parse() {
            Ok(khz) if khz > 0 => Command::Dpidr(khz),
            _ => return Err("dpidr takes a clock in kHz"),
        },
        ["bootloader"] => Command::Bootloader,
        _ => return Err("unknown command"),
    })
}

fn run<T: DapTransport>(dap: &mut CmsisDap<T>, command: Command) -> Result<()> {
    match command {
        Command::Identity => {
            identity(dap)?;
            voltages(dap)
        }
        Command::Led(on) => {
            dap.set_connected_led(on)?;
            println!("status LED {}", if on { "on" } else { "off" });
            Ok(())
        }
        Command::Power(on) => target_power(dap, on),
        Command::Dpidr(khz) => dpidr(dap, khz),
        Command::Bootloader => {
            dap.command(&[VENDOR_BOOTLOADER])?;
            println!("restarting into the bootloader; `dfu-util -l` should list it in a moment");
            Ok(())
        }
    }
}

fn usage(problem: &str) -> ExitCode {
    eprintln!("{problem}");
    eprintln!(
        "usage: probe-hs-check [--serial S] [led on|off | power on|off | dpidr [kHz] | bootloader]"
    );
    ExitCode::FAILURE
}

fn on_off(word: &str) -> Option<bool> {
    match word {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// What `DAP_Info` reports.
fn identity<T: DapTransport>(dap: &mut CmsisDap<T>) -> Result<()> {
    for (id, label) in [
        (info::VENDOR, "vendor"),
        (info::PRODUCT, "product"),
        (info::SERIAL_NUMBER, "serial"),
        (info::PROTOCOL_VERSION, "CMSIS-DAP"),
        (info::FIRMWARE_VERSION, "firmware"),
    ] {
        let value = dap.info_string(id)?;
        println!("{label:<12} {}", value.as_deref().unwrap_or("(none)"));
    }
    let caps = dap.capabilities();
    let names: Vec<&str> = [
        (caps.swd(), "SWD"),
        (caps.jtag(), "JTAG"),
        (caps.swo_uart(), "SWO UART"),
        (caps.swo_manchester(), "SWO Manchester"),
        (caps.atomic_commands(), "atomic commands"),
        (caps.swo_streaming(), "SWO streaming"),
    ]
    .into_iter()
    .filter_map(|(has, name)| has.then_some(name))
    .collect();
    println!("{:<12} {}", "can do", names.join(", "));
    println!(
        "{:<12} {} bytes, {} buffered",
        "packets",
        dap.packet_size(),
        dap.packet_count()
    );
    let swo = dap.info_bytes(info::SWO_BUFFER_SIZE)?;
    if let [a, b, c, d] = swo[..] {
        println!(
            "{:<12} {} bytes",
            "SWO buffer",
            u32::from_le_bytes([a, b, c, d])
        );
    }
    Ok(())
}

/// VTREF and the target's nRESET line, as probe-hs measures them.
fn voltages<T: DapTransport>(dap: &mut CmsisDap<T>) -> Result<()> {
    let r = dap.command(&[VENDOR_VOLTAGES])?;
    let (Some(vtref), Some(nreset)) = (millivolts(&r, 1), millivolts(&r, 3)) else {
        return Err(dseg_core::Error::UnexpectedResponse {
            what: "a voltages answer shorter than 5 bytes",
        });
    };
    println!("{:<12} {:.2} V", "VTREF", f32::from(vtref) / 1000.0);
    println!(
        "{:<12} {:.2} V (filtered, about 5 ms)",
        "nRESET",
        f32::from(nreset) / 1000.0
    );
    Ok(())
}

fn target_power<T: DapTransport>(dap: &mut CmsisDap<T>, on: bool) -> Result<()> {
    let r = dap.command(&[VENDOR_TARGET_POWER, u8::from(on)])?;
    let vtref = millivolts(&r, 2).map_or(f32::NAN, |mv| f32::from(mv) / 1000.0);
    match (r.get(1), on) {
        (Some(0), true) => println!("target power on, VTREF {vtref:.2} V (green LED lit)"),
        (Some(0), false) => println!("target power off, VTREF {vtref:.2} V"),
        (_, _) => {
            println!("target power refused, VTREF {vtref:.2} V");
            if vtref > 0.3 {
                println!("  Something already powers VTREF: the target has its own supply.");
            } else {
                println!(
                    "  VTREF didn't reach 3.0 V within 20 ms: a short or a heavy load on VTREF."
                );
            }
        }
    }
    Ok(())
}

/// Connects over SWD at `khz` and reads `DPIDR`, once at each of the firmware's sampling
/// points (vendor command `0x83`), then releases the pins.
fn dpidr<T: DapTransport>(dap: &mut CmsisDap<T>, khz: u32) -> Result<()> {
    dap.set_clock(khz * 1000)?;
    let mut any = false;
    for (late, name) in [(false, "normal"), (true, "late")] {
        // DAP_Connect and DAP_SWJ_Clock put the firmware back on the default sampling
        // point for the clock, so the choice is sent after them.
        dap.connect(Wire::Swd)?;
        let answer = dap.command(&[VENDOR_SWD_SAMPLE_LATE, u8::from(late)])?;
        if answer.get(1) != Some(&0) {
            println!("{khz} kHz, {name} sampling: not at this clock");
            continue;
        }
        match read_dpidr(dap) {
            Ok(idr) => {
                any = true;
                println!("{khz} kHz, {name} sampling: {}", describe(idr));
            }
            Err(e) => println!("{khz} kHz, {name} sampling: no answer ({e})"),
        }
    }
    // Releases the pins and turns the status LED off.
    dap.disconnect()?;
    if !any {
        println!(
            "Check VTREF (the target must be powered), the cable's orientation, and try a \
             lower clock."
        );
    }
    Ok(())
}

/// The SWD connect sequence, as `DebugPort::connect_swd` sends it: line reset,
/// JTAG-to-SWD, line reset, idle cycles, then the `DPIDR` read that must come first.
fn read_dpidr<T: DapTransport>(dap: &mut CmsisDap<T>) -> Result<DpIdr> {
    const LINE_RESET: [u8; 7] = [0xFF; 7];
    const LINE_RESET_BITS: u16 = 51;
    const JTAG_TO_SWD: [u8; 2] = [0x9E, 0xE7];
    dap.swj_sequence(LINE_RESET_BITS, &LINE_RESET)?;
    dap.swj_sequence(16, &JTAG_TO_SWD)?;
    dap.swj_sequence(LINE_RESET_BITS, &LINE_RESET)?;
    dap.swj_sequence(8, &[0x00])?;
    let mut reads = Vec::with_capacity(1);
    dap.transfer(&[TransferOp::dp_read(0x0)], &mut reads)?;
    reads
        .first()
        .copied()
        .map(DpIdr)
        .ok_or(dseg_core::Error::UnexpectedResponse {
            what: "a DPIDR read that returned no value",
        })
}

fn describe(idr: DpIdr) -> String {
    let designer = match idr.designer() {
        0x23B => "Arm".to_owned(),
        other => format!("JEP106 {other:#05x}"),
    };
    format!(
        "DPIDR {:#010x}: DPv{}, designer {designer}, part {:#04x}, revision {}{}",
        idr.0,
        idr.version(),
        idr.part_number(),
        idr.revision(),
        if idr.is_minimal() { ", minimal" } else { "" }
    )
}

fn millivolts(response: &[u8], at: usize) -> Option<u16> {
    response
        .get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
}
