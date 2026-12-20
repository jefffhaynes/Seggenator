//! `dbg-bench`: compares the engine with probe-rs on a real board.
//!
//! ```text
//! dbg-bench --list
//! dbg-bench --probe dap-0001A --probe-rs-chip STM32F407VGTx [--image fw.elf] [--record DIR]
//! ```
//!
//! Exits with status 1 when any check disagrees, and 2 when the run itself fails.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use dbg_bench::BenchOptions;
use dbg_bench::probe_rs::ProbeRsCli;
use dbg_bench::script::Attach;
use dbg_engine::{Engine, ProbeId};

/// Compare the engine with probe-rs on a real board.
#[derive(Debug, Parser)]
#[command(version)]
struct Args {
    /// List the probes the engine sees, then exit.
    #[arg(long)]
    list: bool,
    /// The engine's probe id (from --list).
    #[arg(long, required_unless_present = "list")]
    probe: Option<String>,
    /// probe-rs's name for the chip, such as STM32F407VGTx.
    #[arg(long, required_unless_present = "list")]
    probe_rs_chip: Option<String>,
    /// probe-rs probe selector (VID:PID or VID:PID:SERIAL), if several probes are connected.
    #[arg(long)]
    probe_rs_probe: Option<String>,
    /// The probe-rs program.
    #[arg(long, default_value = "probe-rs")]
    probe_rs: PathBuf,
    /// Chip name for the engine, instead of detection.
    #[arg(long)]
    chip: Option<String>,
    /// SWD clock in Hz.
    #[arg(long)]
    clock: Option<u32>,
    /// Hold reset while the engine connects.
    #[arg(long)]
    connect_under_reset: bool,
    /// Image to flash (ELF or Intel HEX). Without it, only reads are compared.
    #[arg(long)]
    image: Option<PathBuf>,
    /// Directory to save recordings and their expectations in, for replay tests.
    #[arg(long)]
    record: Option<PathBuf>,
    /// Print the report as JSON.
    #[arg(long)]
    json: bool,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = Args::parse();
    let engine = Engine::default();
    if args.list {
        return match engine.probes().await {
            Ok(probes) => {
                for p in probes {
                    println!("{}\t{}", p.id, p.name);
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(2)
            }
        };
    }
    let (Some(probe), Some(chip)) = (args.probe, args.probe_rs_chip) else {
        unreachable!("clap requires --probe and --probe-rs-chip without --list");
    };
    let mut reference = ProbeRsCli::new(&args.probe_rs, &chip, args.probe_rs_probe.as_deref());
    let version = match reference.version() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    if let Some(dir) = &args.record {
        if let Err(e) = std::fs::create_dir_all(dir) {
            eprintln!("error: cannot create {}: {e}", dir.display());
            return ExitCode::from(2);
        }
    }
    let options = BenchOptions {
        probe: ProbeId(probe.clone()),
        attach: Attach {
            chip: args.chip,
            clock_hz: args.clock,
            connect_under_reset: args.connect_under_reset,
            halt: false,
            catch_faults: true,
        },
        image: args.image,
        record: args.record,
        notes: vec![
            format!("probe: {probe}"),
            format!("reference: {version}, chip {chip}"),
        ],
    };
    let report = match dbg_bench::run(&engine, &mut reference, &options).await {
        Ok(report) => report,
        Err(e) => {
            eprintln!("error: {e}");
            if let Some(hint) = e.hint() {
                eprintln!("hint: {hint}");
            }
            return ExitCode::from(2);
        }
    };
    if args.json {
        match serde_json::to_string_pretty(&report) {
            Ok(text) => println!("{text}"),
            Err(e) => eprintln!("error: {e}"),
        }
    } else {
        println!("Reference: {version}\n");
        print!("{}", report.to_markdown());
        println!("\nprobe-rs commands run:");
        for command in &reference.commands {
            println!("  {command}");
        }
    }
    if report.all_agree() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
