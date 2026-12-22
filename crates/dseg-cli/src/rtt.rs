//! `dseg rtt`: SEGGER RTT on every channel at once, decoded, timestamped by the host,
//! recorded to disk, searchable and scriptable.
//!
//! `dseg rtt` (the same as `dseg rtt watch`) attaches through the debug engine, shows every
//! up channel live and records everything to a JSON Lines file. The other subcommands work
//! on the target (`channels`, `send`) or on a recording (`query`, `summary`, `plot`).

use std::io::{self, BufRead, IsTerminal, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use clap::{Args, Subcommand, ValueEnum};
use dseg_engine::sim::{SharedSim, SimTarget};
use dseg_engine::{Engine, EngineConfig, ProbeDescriptor, ProbeKind, Session, SessionOptions};
use dseg_rtt::decode::Format;
use dseg_rtt::elf::Firmware;
use dseg_rtt::engine::{block_on, locate};
use dseg_rtt::layout::{Direction, Mode};
use dseg_rtt::locate::{Locate, MemRegion, parse_number};
use dseg_rtt::log::{Limits, Recording, RttLog, run_query};
use dseg_rtt::plot;
use dseg_rtt::query::{Context, Query, parse_duration};
use dseg_rtt::record::{Kind, Level, Record, local_time, utc_time};
use dseg_rtt::service::{RttService, ServiceStatus};
use dseg_rtt::session::{Action, ChannelStatus, SessionConfig, Trigger};
use dseg_rtt::sim::{DemoFirmware, Scenario};
use dseg_rtt::summary::{SummaryOptions, summarize};
use dseg_rtt::telnet::{JLINK_RTT_PORT, TelnetServer};

const EXAMPLES: &str = "\
Examples:
  dseg rtt --sim                          every channel of a simulated board, live
  dseg rtt --elf app.elf                  the only probe; control block and defmt from the ELF
  dseg rtt -f 'level>=warn'               show warnings and errors (everything is recorded)
  dseg rtt --halt-on /HardFault/          halt the core when the firmware reports a fault
  dseg rtt --until '/tests passed/' --fail-on 'level>=error' --duration 60s
  dseg rtt --telnet                       also serve channel 0 on port 19021, like J-Link
  dseg rtt query 'around:/HardFault/,2s'  what happened around the fault, from the last recording
  dseg rtt summary                        rates, step changes and top problems
  dseg rtt plot -s rpm,temp               chart numbers the firmware printed as name=value

While watching, typed lines go to down channel 0. Lines starting with ':' are commands:
:mark TEXT, :find QUERY, :summary, :channels, :quit (and ::text sends ':text').

Recordings go to $DSEG_RTT_DIR, or else the platform's state directory
(~/.local/state/dseg/rtt, ~/Library/Logs/dseg/rtt or %LOCALAPPDATA%\\dseg\\rtt).";

const QUERY_HELP: &str = "\
A query is space-separated terms that must all match; prefix a term with '-' to negate it,
and put 'or' between two terms to match either (level>=warn or kind:gap).
  level>=warn, level:error       levels: trace debug info warn error
  module:i2c*                    the module or tag a line was logged from (glob)
  ch:1, ch:0,2   term:1          channels; virtual terminals of channel 0
  kind:gap                       text defmt binary cbor sent marker gap trigger event
  /time ?out/i   timeout  \"no ack\" regular expression, words, phrases
  since:14:02:10 until:+30s last:5m      wall-clock, from-start or relative times
  seq:100..200                   sequence numbers
  around:/HardFault/,2s          records within 2 s of a match (also before: and after:)
  limit:20  tail:20              first or last records only";

/// Arguments of `dseg rtt`.
#[derive(Debug, Args)]
#[command(
    args_conflicts_with_subcommands = true,
    after_help = EXAMPLES,
    about = "Live RTT on every channel, recorded and searchable"
)]
pub struct RttArgs {
    #[command(subcommand)]
    command: Option<RttCommand>,
    #[command(flatten)]
    watch: WatchArgs,
}

#[derive(Debug, Subcommand)]
enum RttCommand {
    /// Show every channel live and record it (the default).
    #[command(after_help = EXAMPLES)]
    Watch(WatchArgs),
    /// List the target's RTT channels.
    Channels(ChannelsArgs),
    /// Send text to a down channel, optionally waiting for a reply.
    Send(SendArgs),
    /// Search a recording.
    #[command(after_help = QUERY_HELP)]
    Query(QueryArgs),
    /// Summarise a recording: rates, step changes, top problems and new messages.
    Summary(SummaryArgs),
    /// Plot numbers from a recording: name=value pairs in text, numbers in CBOR.
    Plot(PlotArgs),
    /// List recordings, newest first.
    Recordings {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Which target to attach to and where its control block is.
#[derive(Clone, Debug, Args)]
struct TargetArgs {
    /// Use a simulated board running demo firmware instead of a probe.
    #[arg(long, conflicts_with_all = ["probe", "chip", "pack", "connect_under_reset"])]
    sim: bool,
    /// Probe: its id, serial number, or a unique part of either. Default: the only probe.
    #[arg(long)]
    probe: Option<String>,
    /// Chip name, such as nRF52840 or STM32L476RG, instead of detection. Chips outside
    /// the built-in families are looked up in CMSIS-Packs: those given with --pack, then
    /// those installed in the CMSIS pack root.
    #[arg(long)]
    chip: Option<String>,
    /// A CMSIS-Pack describing the chip: a .pack file, an unpacked pack, a .pdsc file,
    /// or a directory of packs (repeatable).
    #[arg(long, value_name = "PATH")]
    pack: Vec<PathBuf>,
    /// Hold reset while connecting, for firmware that turns off the debug pins.
    #[arg(long)]
    connect_under_reset: bool,
    /// Firmware ELF: the control block address from its _SEGGER_RTT symbol, the RAM to
    /// scan, and defmt tables.
    #[arg(long, value_name = "FILE")]
    elf: Option<PathBuf>,
    /// Control block address, instead of searching.
    #[arg(long, value_name = "ADDRESS", value_parser = parse_number, conflicts_with = "scan")]
    address: Option<u64>,
    /// RAM to search for the control block, as START..END, START+LEN or START:LEN
    /// (repeatable). Default: the ELF's RAM, else the chip's.
    #[arg(long, value_name = "RANGE")]
    scan: Vec<MemRegion>,
}

#[derive(Clone, Debug, Args)]
struct WatchArgs {
    #[command(flatten)]
    target: TargetArgs,
    /// Show only these up channels (repeatable). Everything is still recorded.
    #[arg(short, long = "channel", value_name = "N")]
    channels: Vec<u8>,
    /// Decoder for one channel as CH=FORMAT, or for all as FORMAT (repeatable). Formats:
    /// auto, text, defmt, hex, cobs, cbor, off. Default: auto, by channel name, ELF and
    /// content.
    #[arg(long = "format", value_name = "[CH=]FORMAT")]
    formats: Vec<String>,
    /// Regular expression for the firmware's line layout, with named groups level, module
    /// and ts, when the built-in styles don't recognise it.
    #[arg(long, value_name = "REGEX")]
    line_format: Option<String>,
    /// Up channel mode while attached: block (lossless; firmware waits for the host), skip
    /// or trim. The firmware's modes are restored on exit.
    #[arg(long)]
    mode: Option<Mode>,
    /// Show only records matching this query (see `dseg rtt query --help`).
    #[arg(short, long, value_name = "QUERY", allow_hyphen_values = true)]
    filter: Option<String>,
    /// Print records as JSON Lines.
    #[arg(long)]
    json: bool,
    /// Timestamp style.
    #[arg(long, value_enum, default_value_t = TimeStyle::Local)]
    time: TimeStyle,
    /// Don't colour output.
    #[arg(long)]
    no_color: bool,
    /// Record to this file instead of a new file in the recordings directory.
    #[arg(long, value_name = "FILE", conflicts_with = "no_record")]
    record: Option<PathBuf>,
    /// Don't record.
    #[arg(long)]
    no_record: bool,
    /// Halt the core when a record matches (repeatable). The core stays halted after the
    /// viewer exits, for a debugger to inspect.
    #[arg(long, value_name = "QUERY", allow_hyphen_values = true)]
    halt_on: Vec<String>,
    /// Drop a marker on the timeline when a record matches (repeatable).
    #[arg(long, value_name = "QUERY", allow_hyphen_values = true)]
    mark_on: Vec<String>,
    /// Stop with exit status 1 when a record matches (repeatable).
    #[arg(long, value_name = "QUERY", allow_hyphen_values = true)]
    fail_on: Vec<String>,
    /// Stop with exit status 0 when a record matches (repeatable).
    #[arg(long, value_name = "QUERY", allow_hyphen_values = true)]
    until: Vec<String>,
    /// Stop after this long, such as 30s or 5m. With --until, ending this way exits with
    /// status 2.
    #[arg(long, value_parser = duration)]
    duration: Option<Duration>,
    /// Also serve the shell channel on a J-Link compatible telnet port.
    #[arg(long, value_name = "PORT", num_args = 0..=1, default_missing_value = "19021")]
    telnet: Option<u16>,
    /// Channel for typed input and telnet: up and down channel N.
    #[arg(long, value_name = "N", default_value_t = 0)]
    shell: usize,
    /// Print a summary on exit.
    #[arg(long)]
    summary: bool,
    /// Demo firmware behaviour for --sim.
    #[arg(long, value_enum, default_value_t = ScenarioArg::Demo)]
    scenario: ScenarioArg,
}

#[derive(Debug, Args)]
struct ChannelsArgs {
    #[command(flatten)]
    target: TargetArgs,
    /// Print JSON.
    #[arg(long)]
    json: bool,
    /// How long to wait for the firmware to set up RTT.
    #[arg(long, value_parser = duration, default_value = "5s")]
    timeout: Duration,
}

#[derive(Debug, Args)]
struct SendArgs {
    #[command(flatten)]
    target: TargetArgs,
    /// Text to send; a newline is added unless --no-newline. `-` reads standard input.
    text: String,
    /// Down channel.
    #[arg(short, long, default_value_t = 0)]
    channel: usize,
    /// Don't add a newline.
    #[arg(long)]
    no_newline: bool,
    /// Wait for a record matching this query after sending, print it, and exit with
    /// status 1 if none arrives in time.
    #[arg(long, value_name = "QUERY", allow_hyphen_values = true)]
    expect: Option<String>,
    /// How long to wait for RTT, room in the buffer, and --expect.
    #[arg(long, value_parser = duration, default_value = "5s")]
    timeout: Duration,
    /// Print JSON.
    #[arg(long)]
    json: bool,
}

/// Which recording to read.
#[derive(Debug, Args)]
struct FileArg {
    /// Recording to read. Default: the newest in the recordings directory.
    #[arg(short = 'r', long = "recording", value_name = "FILE")]
    file: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct QueryArgs {
    /// The query; empty matches everything.
    #[arg(default_value = "", allow_hyphen_values = true)]
    query: String,
    #[command(flatten)]
    file: FileArg,
    /// Show at most this many records; 0 shows all.
    #[arg(short = 'n', long, default_value_t = 200)]
    limit: usize,
    /// Print only the number of matching records.
    #[arg(long)]
    count: bool,
    /// Print records as JSON Lines.
    #[arg(long)]
    json: bool,
    /// Timestamp style.
    #[arg(long, value_enum, default_value_t = TimeStyle::Local)]
    time: TimeStyle,
    /// Don't colour output.
    #[arg(long)]
    no_color: bool,
}

#[derive(Debug, Args)]
struct SummaryArgs {
    #[command(flatten)]
    file: FileArg,
    /// Summarise only records matching this query, such as last:10m.
    #[arg(short, long, value_name = "QUERY", allow_hyphen_values = true)]
    filter: Option<String>,
    /// Seconds per bucket when looking for step changes in rates.
    #[arg(long, default_value_t = 5)]
    window: u64,
    /// Print JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct PlotArgs {
    #[command(flatten)]
    file: FileArg,
    /// Take numbers only from records matching this query.
    #[arg(short, long, value_name = "QUERY", allow_hyphen_values = true)]
    filter: Option<String>,
    /// Series to plot, by name (comma-separated or repeated). Default: all.
    #[arg(short, long, value_delimiter = ',')]
    series: Vec<String>,
    /// Regular expression whose named groups are the series, instead of name=value pairs.
    #[arg(long, value_name = "REGEX")]
    pattern: Option<String>,
    /// Print CSV (time_us,series,value) instead of charts.
    #[arg(long)]
    csv: bool,
    /// One sparkline per series instead of charts.
    #[arg(long)]
    compact: bool,
    /// Chart width in characters. Default: the terminal's.
    #[arg(long)]
    width: Option<usize>,
    /// Chart height in lines.
    #[arg(long, default_value_t = 8)]
    height: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum TimeStyle {
    /// Local wall-clock time to the millisecond.
    Local,
    /// RFC 3339 in UTC, to the microsecond.
    Utc,
    /// Seconds since the first record shown.
    Elapsed,
    /// Seconds since the previous record shown.
    Delta,
    /// No timestamps.
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum ScenarioArg {
    /// Telemetry, a shell, then I2C errors from 8 s and a hard fault and reset at 12 s,
    /// repeating.
    Demo,
    /// Telemetry and a shell, nothing going wrong.
    Steady,
}

fn duration(s: &str) -> Result<Duration, String> {
    parse_duration(s)
        .map(Duration::from_micros)
        .ok_or_else(|| format!("not a duration: {s:?} (try 500ms, 30s, 5m)"))
}

/// Runs `dseg rtt`.
pub fn run(args: RttArgs) -> Result<ExitCode, String> {
    match args.command {
        None => watch(args.watch),
        Some(RttCommand::Watch(w)) => watch(w),
        Some(RttCommand::Channels(c)) => channels(c),
        Some(RttCommand::Send(s)) => send(s),
        Some(RttCommand::Query(q)) => query(q),
        Some(RttCommand::Summary(s)) => summary(s),
        Some(RttCommand::Plot(p)) => plot_cmd(p),
        Some(RttCommand::Recordings { json }) => recordings(json),
    }
}

// ---------------------------------------------------------------------------------------
// Targets

/// An open session and, for `--sim`, the demo firmware writing its RAM.
struct Target {
    session: Session,
    firmware: Option<Arc<Firmware>>,
    source: String,
    _sim: Option<SimFirmware>,
    _engine: Engine,
}

impl Drop for Target {
    fn drop(&mut self) {
        // Wait for the session to detach and release the probe: the process usually
        // exits right after this, and a probe cut off in the middle of a command (an
        // ST-LINK in particular) can stop answering until it is unplugged.
        if let Err(e) = self.session.close_blocking(Duration::from_secs(5)) {
            eprintln!("dseg: closing the session: {e}");
        }
    }
}

/// Runs [`DemoFirmware`] against a simulated target in real time, pausing while the
/// simulated core is halted.
struct SimFirmware {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SimFirmware {
    fn start(sim: SharedSim, scenario: Scenario) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let seed = Instant::now().elapsed().as_nanos() as u64 ^ std::process::id() as u64;
        let thread = std::thread::Builder::new()
            .name("demo-firmware".into())
            .spawn(move || {
                let mut fw = DemoFirmware::new(scenario, seed);
                let mut target_us = 1;
                let mut last = Instant::now();
                while !flag.load(Ordering::Relaxed) {
                    let now = Instant::now();
                    let step = now.duration_since(last).as_micros() as u64;
                    last = now;
                    let mut target = sim.lock();
                    if !target.is_halted() {
                        target_us += step;
                        fw.run_until(&mut *target, target_us);
                    }
                    drop(target);
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
            .expect("spawning the demo firmware thread");
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for SimFirmware {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn engine_error(e: dseg_engine::Error) -> String {
    match e.hint() {
        Some(hint) => format!("{e}. {hint}"),
        None => e.to_string(),
    }
}

/// Opens the board, or the simulated one. `leave_halted` keeps a core that is halted when
/// the viewer exits halted, for a debugger to inspect.
fn open_target(
    args: &TargetArgs,
    scenario: ScenarioArg,
    leave_halted: bool,
) -> Result<Target, String> {
    let firmware = match &args.elf {
        Some(path) => Some(Arc::new(
            Firmware::load(path).map_err(|e| format!("{}: {e}", path.display()))?,
        )),
        None => None,
    };
    if args.sim {
        let engine = Engine::new(EngineConfig {
            usb: false,
            ..Default::default()
        });
        let simulator = engine.add_simulator(SimTarget::free_running());
        let session = block_on(engine.open(&simulator.id, SessionOptions::default()))
            .map_err(engine_error)?;
        let scenario = match scenario {
            ScenarioArg::Demo => Scenario::Demo,
            ScenarioArg::Steady => Scenario::Steady,
        };
        return Ok(Target {
            session,
            firmware,
            source: "simulated board running the demo firmware".into(),
            _sim: Some(SimFirmware::start(simulator.sim, scenario)),
            _engine: engine,
        });
    }

    let engine = Engine::new(EngineConfig::default());
    let probes: Vec<ProbeDescriptor> = block_on(engine.probes())
        .map_err(engine_error)?
        .into_iter()
        .filter(|p| p.kind != ProbeKind::Simulated)
        .collect();
    let probe = pick_probe(&probes, args.probe.as_deref())?;
    let options = SessionOptions {
        chip: args.chip.clone(),
        packs: args.pack.clone(),
        connect_under_reset: args.connect_under_reset,
        halt: false,
        // A viewer must not change how the firmware behaves: let its fault handlers run
        // and report over RTT.
        catch_faults: false,
        leave_halted,
        ..Default::default()
    };
    let session = block_on(engine.open(&probe.id, options)).map_err(engine_error)?;
    let source = format!("{} via {}", session.target().chip, probe.name);
    Ok(Target {
        session,
        firmware,
        source,
        _sim: None,
        _engine: engine,
    })
}

fn pick_probe<'a>(
    probes: &'a [ProbeDescriptor],
    wanted: Option<&str>,
) -> Result<&'a ProbeDescriptor, String> {
    let list = || {
        probes
            .iter()
            .map(|p| {
                format!(
                    "\n  {}  {}{}",
                    p.id,
                    p.name,
                    p.serial_number
                        .as_deref()
                        .map(|s| format!(" (serial {s})"))
                        .unwrap_or_default()
                )
            })
            .collect::<String>()
    };
    let Some(wanted) = wanted else {
        return match probes {
            [] => Err(
                "no debug probes found. Plug one in, or try --sim to see RTT on a \
                       simulated board"
                    .into(),
            ),
            [only] => Ok(only),
            _ => Err(format!(
                "{} probes found; choose one with --probe:{}",
                probes.len(),
                list()
            )),
        };
    };
    if let Some(p) = probes
        .iter()
        .find(|p| p.id.0 == wanted || p.serial_number.as_deref() == Some(wanted))
    {
        return Ok(p);
    }
    let lower = wanted.to_lowercase();
    let matches: Vec<_> = probes
        .iter()
        .filter(|p| {
            p.id.0.to_lowercase().contains(&lower)
                || p.serial_number
                    .as_deref()
                    .is_some_and(|s| s.to_lowercase().contains(&lower))
        })
        .collect();
    match matches.as_slice() {
        [only] => Ok(only),
        [] => Err(format!("no probe matches {wanted:?}. Probes:{}", list())),
        _ => Err(format!(
            "{} probes match {wanted:?}; be more specific:{}",
            matches.len(),
            list()
        )),
    }
}

fn session_config(args: &TargetArgs, target: &Target) -> SessionConfig {
    let how = if let Some(address) = args.address {
        Locate::Address(address)
    } else if !args.scan.is_empty() {
        Locate::Scan(args.scan.clone())
    } else {
        locate(target.session.target(), target.firmware.as_deref())
    };
    let mut config = SessionConfig::new(how);
    config.firmware = target.firmware.clone();
    config.source = Some(target.source.clone());
    config
}

/// Starts RTT and waits until it is attached.
fn attach(target: &Target, config: SessionConfig, timeout: Duration) -> Result<RttService, String> {
    let service = dseg_rtt::engine::start(&target.session, config, RttLog::new());
    let deadline = Instant::now() + timeout;
    loop {
        let status = service.status();
        if status.attached {
            return Ok(service);
        }
        if Instant::now() >= deadline {
            let why = status
                .waiting_for
                .unwrap_or_else(|| "the control block was not found".into());
            return Err(format!("RTT did not start within {timeout:?}: {why}"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ---------------------------------------------------------------------------------------
// watch

/// What ended a watch.
#[derive(Debug, PartialEq, Eq)]
enum End {
    Interrupted,
    Quit,
    TimeUp,
    Stopped { success: bool },
}

fn parse_streaming(text: &str, flag: &str) -> Result<Query, String> {
    let q = Query::parse(text).map_err(|e| format!("{flag} {text:?}: {e}"))?;
    if !q.is_streamable() {
        return Err(format!(
            "{flag} {text:?}: only per-record terms work here, not around:, before:, after:, \
             limit: or tail:"
        ));
    }
    Ok(q)
}

fn parse_formats(specs: &[String], config: &mut SessionConfig) -> Result<(), String> {
    for spec in specs {
        match spec.split_once('=') {
            Some((ch, format)) => {
                let ch: usize = ch
                    .trim()
                    .parse()
                    .map_err(|_| format!("--format {spec:?}: {ch:?} is not a channel number"))?;
                let format: Format = format.trim().parse()?;
                config.formats.insert(ch, format);
            }
            None => config.default_format = spec.trim().parse()?,
        }
    }
    Ok(())
}

fn default_recording_path(source: &str) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let tag = if source.starts_with("simulated") {
        "sim".to_owned()
    } else {
        source
            .split(" via ")
            .next()
            .unwrap_or("target")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect()
    };
    recordings_dir().join(format!("{stamp}_{tag}.jsonl"))
}

fn watch(args: WatchArgs) -> Result<ExitCode, String> {
    // Check every query before touching the target.
    let filter = args
        .filter
        .as_deref()
        .map(|f| parse_streaming(f, "--filter"))
        .transpose()?;
    let mut triggers = Vec::new();
    for (list, flag, action) in [
        (&args.halt_on, "--halt-on", Action::Halt),
        (&args.mark_on, "--mark-on", Action::Marker),
        (&args.fail_on, "--fail-on", Action::Stop { success: false }),
        (&args.until, "--until", Action::Stop { success: true }),
    ] {
        for text in list {
            triggers.push(Trigger::new(parse_streaming(text, flag)?, action.clone()));
        }
    }
    let line_format = args
        .line_format
        .as_deref()
        .map(regex::Regex::new)
        .transpose()
        .map_err(|e| format!("--line-format: {e}"))?;

    let interrupted = Arc::new(AtomicBool::new(false));
    let flag = interrupted.clone();
    // Ctrl-C ends the watch cleanly so channel modes are restored and the recording is
    // flushed; a second Ctrl-C exits at once.
    let _ = ctrlc::set_handler(move || {
        if flag.swap(true, Ordering::SeqCst) {
            std::process::exit(130);
        }
    });

    // A core halted by --halt-on keeps its state for a debugger after the viewer exits.
    let target = open_target(&args.target, args.scenario, !args.halt_on.is_empty())?;
    let mut config = session_config(&args.target, &target);
    parse_formats(&args.formats, &mut config)?;
    config.line_format = line_format;
    config.up_mode = args.mode;

    let log = RttLog::new();
    if !args.no_record {
        let path = args
            .record
            .clone()
            .unwrap_or_else(|| default_recording_path(&target.source));
        log.record_to(&path, Some(target.source.clone()))
            .map_err(|e| format!("recording to {}: {e}", path.display()))?;
    }
    let color = !args.no_color && !args.json && use_color(io::stdout().is_terminal());
    let note = Notes {
        color: use_color(io::stderr().is_terminal()) && !args.no_color,
    };
    note.say(&format!("Attached to {}.", target.source));
    if let Some(path) = log.recording_path() {
        note.say(&format!("Recording to {}", path.display()));
    }

    let service = dseg_rtt::engine::start(&target.session, config, log.clone());
    for t in triggers {
        service.add_trigger(t);
    }
    let mut telnet = match args.telnet {
        Some(port) => {
            let addr = SocketAddr::from(([127, 0, 0, 1], port));
            let server = TelnetServer::bind(addr, args.shell, args.shell)
                .map_err(|e| format!("telnet port {port}: {e}"))?;
            let tap = service
                .tap(args.shell)
                .ok_or("the RTT service stopped before it started")?;
            let compat = if port == JLINK_RTT_PORT {
                ", like J-Link"
            } else {
                ""
            };
            note.say(&format!(
                "Serving channel {} on telnet localhost:{port}{compat}.",
                args.shell
            ));
            Some((server, tap))
        }
        None => None,
    };
    let input = spawn_stdin_reader();

    let shown = |r: &Record| {
        let channel_hidden = !args.channels.is_empty()
            && r.kind.is_data()
            && r.channel.is_some_and(|c| !args.channels.contains(&c));
        let ctx = Context {
            now_us: dseg_rtt::clock::unix_micros(),
            start_us: 0,
        };
        !channel_hidden && filter.as_ref().is_none_or(|f| f.matches(r, &ctx))
    };
    let mut printer = Printer::new(color, args.time, args.json);
    let mut stdout = io::stdout().lock();
    let started = Instant::now();
    let mut cursor = 0;
    let mut pending_input: Vec<String> = Vec::new();
    let mut last_wait: Option<String> = None;
    let mut attaches = 0;
    let end = loop {
        let status = service.status();
        // Records first, so that whatever stopped the watch is shown before it ends.
        let page = log.read(
            cursor,
            None,
            Limits {
                max_records: 5000,
                max_bytes: usize::MAX,
            },
        );
        cursor = page.next_cursor;
        if page.missed > 0 {
            note.warn(&format!(
                "{} records left memory before they were shown; they are in the recording.",
                page.missed
            ));
        }
        for r in page.records.iter().filter(|r| shown(r)) {
            printer
                .print(&mut stdout, r)
                .map_err(|e| format!("writing output: {e}"))?;
        }
        let _ = stdout.flush();

        if status.stats.attaches > attaches {
            attaches = status.stats.attaches;
            last_wait = None;
            if !args.json {
                note.say(&describe_channels(&status.channels));
            }
        }
        if !status.attached && status.waiting_for != last_wait {
            if let Some(w) = &status.waiting_for {
                note.say(&format!("Waiting for RTT: {w}"));
            }
            last_wait = status.waiting_for.clone();
        }

        if let Some(success) = status.stopped {
            break End::Stopped { success };
        }
        if interrupted.load(Ordering::SeqCst) {
            break End::Interrupted;
        }
        if args.duration.is_some_and(|d| started.elapsed() >= d) {
            break End::TimeUp;
        }

        while let Ok(line) = input.try_recv() {
            pending_input.push(line);
        }
        if status.attached && !pending_input.is_empty() {
            let mut quit = false;
            for line in std::mem::take(&mut pending_input) {
                match command(&line, &service, &log, &mut printer, &note) {
                    Typed::Quit => quit = true,
                    Typed::Done => {}
                    Typed::Send(text) => {
                        let mut data = text.into_bytes();
                        data.push(b'\n');
                        if let Err(e) = service.send(args.shell, &data, Duration::from_secs(1)) {
                            note.warn(&format!("send to down channel {}: {e}", args.shell));
                        }
                    }
                }
            }
            if quit {
                break End::Quit;
            }
        }

        if let Some((server, tap)) = telnet.as_mut() {
            while let Ok(bytes) = tap.try_recv() {
                server.broadcast(&bytes);
            }
            let typed = server.service();
            if !typed.is_empty()
                && status.attached
                && let Err(e) =
                    service.send(server.down_channel, &typed, Duration::from_millis(200))
            {
                note.warn(&format!(
                    "telnet input to down channel {}: {e}",
                    server.down_channel
                ));
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    };

    service.stop();
    // Show what arrived while stopping, such as the detach.
    for r in log
        .read(cursor, None, Limits::unlimited())
        .records
        .iter()
        .filter(|r| shown(r))
    {
        let _ = printer.print(&mut stdout, r);
    }
    let records = log.next_seq();
    let path = log.recording_path();
    let recording_error = log.recording_error();
    let summary = log.summary(&SummaryOptions::default());
    if args.summary {
        if args.json {
            let _ = writeln!(
                stdout,
                "{}",
                serde_json::to_string(&summary).expect("summaries serialize")
            );
        } else {
            let _ = writeln!(stdout, "\n{}", summary.to_text());
        }
    } else if !summary.headline.is_empty() {
        note.say(&summary.headline);
    }
    match (path, recording_error) {
        (_, Some(e)) => note.warn(&format!("recording failed: {e}")),
        (Some(p), None) => note.say(&format!("{records} records recorded to {}", p.display())),
        (None, None) => {}
    }
    drop(target);
    Ok(match end {
        End::Stopped { success: true } | End::Interrupted | End::Quit => ExitCode::SUCCESS,
        End::Stopped { success: false } => ExitCode::from(1),
        End::TimeUp if !args.until.is_empty() => {
            note.warn("time ran out before --until matched");
            ExitCode::from(2)
        }
        End::TimeUp => ExitCode::SUCCESS,
    })
}

fn describe_channels(channels: &[ChannelStatus]) -> String {
    let parts: Vec<String> = channels
        .iter()
        .map(|c| {
            let dir = match c.direction {
                Direction::Up => "up",
                Direction::Down => "down",
            };
            let format = c
                .format
                .map(|f| format!(", {}", f.as_str()))
                .unwrap_or_default();
            format!(
                "{dir} {} {} ({}{format})",
                c.index,
                c.name.as_deref().unwrap_or("-"),
                human_size(c.size as u64)
            )
        })
        .collect();
    format!("Channels: {}", parts.join(" · "))
}

fn human_size(bytes: u64) -> String {
    if bytes >= 1 << 20 && bytes.is_multiple_of(1 << 20) {
        format!("{} MiB", bytes >> 20)
    } else if bytes >= 1 << 10 && bytes.is_multiple_of(1 << 10) {
        format!("{} KiB", bytes >> 10)
    } else {
        format!("{bytes} B")
    }
}

/// What a typed line asks for.
enum Typed {
    Send(String),
    Done,
    Quit,
}

fn command(
    line: &str,
    service: &RttService,
    log: &RttLog,
    printer: &mut Printer,
    note: &Notes,
) -> Typed {
    let Some(rest) = line.strip_prefix(':') else {
        return Typed::Send(line.to_owned());
    };
    if rest.starts_with(':') {
        return Typed::Send(rest.to_owned());
    }
    let (name, arg) = rest.split_once(' ').unwrap_or((rest, ""));
    let arg = arg.trim();
    match name {
        "q" | "quit" | "exit" => return Typed::Quit,
        "mark" | "m" => {
            let text = if arg.is_empty() { "mark" } else { arg };
            service.mark(text);
        }
        "find" | "f" => match Query::parse(arg) {
            Ok(q) => {
                let found = log.query(
                    &q,
                    Limits {
                        max_records: 50,
                        max_bytes: usize::MAX,
                    },
                );
                let mut err = io::stderr().lock();
                for r in &found.records {
                    let _ = printer.print(&mut err, r);
                }
                note.say(&format!(
                    "{} of {} matching records shown.",
                    found.records.len(),
                    found.total
                ));
            }
            Err(e) => note.warn(&e.to_string()),
        },
        "summary" | "s" => {
            let summary = log.summary(&SummaryOptions::default());
            eprintln!("{}", summary.to_text());
        }
        "channels" | "c" => note.say(&describe_channels(&service.status().channels)),
        _ => note.say(
            "Commands: :mark TEXT, :find QUERY, :summary, :channels, :quit. \
             Other lines go to the target; ::text sends ':text'.",
        ),
    }
    Typed::Done
}

fn spawn_stdin_reader() -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("stdin".into())
        .spawn(move || {
            for line in io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    rx
}

// ---------------------------------------------------------------------------------------
// channels and send

fn channels(args: ChannelsArgs) -> Result<ExitCode, String> {
    let target = open_target(&args.target, ScenarioArg::Steady, false)?;
    let config = session_config(&args.target, &target);
    let service = attach(&target, config, args.timeout)?;
    let status: ServiceStatus = service.status();
    let address = service
        .log()
        .records()
        .iter()
        .rev()
        .find_map(|r| r.value.as_ref()?.get("address")?.as_u64());
    service.stop();
    if args.json {
        let v = serde_json::json!({ "address": address, "channels": status.channels });
        println!(
            "{}",
            serde_json::to_string_pretty(&v).expect("JSON values serialize")
        );
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(a) = address {
        println!("Control block at {a:#010x}");
    }
    println!(
        "{:<5} {:>3}  {:<20} {:>9}  {:<10} {:<6} {:<7}",
        "DIR", "CH", "NAME", "SIZE", "BUFFER", "MODE", "FORMAT"
    );
    for c in &status.channels {
        println!(
            "{:<5} {:>3}  {:<20} {:>9}  {:#010x} {:<6} {:<7}",
            c.direction.to_string(),
            c.index,
            c.name.as_deref().unwrap_or("-"),
            human_size(c.size as u64),
            c.buffer,
            c.mode.as_str(),
            c.format.map_or("-", |f| f.as_str()),
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn send(args: SendArgs) -> Result<ExitCode, String> {
    let expect = args
        .expect
        .as_deref()
        .map(|e| parse_streaming(e, "--expect"))
        .transpose()?;
    let mut data = if args.text == "-" {
        let mut buf = Vec::new();
        io::Read::read_to_end(&mut io::stdin(), &mut buf)
            .map_err(|e| format!("reading standard input: {e}"))?;
        buf
    } else {
        args.text.clone().into_bytes()
    };
    if !args.no_newline && data.last() != Some(&b'\n') {
        data.push(b'\n');
    }
    let target = open_target(&args.target, ScenarioArg::Steady, false)?;
    let config = session_config(&args.target, &target);
    let service = attach(&target, config, args.timeout)?;
    let cursor = service.log().next_seq();
    let sent = service.send(args.channel, &data, args.timeout)?;
    let reply = expect
        .as_ref()
        .map(|q| service.log().wait_for(cursor, q, args.timeout));
    service.stop();
    if args.json {
        let mut v =
            serde_json::json!({ "channel": args.channel, "sent": sent, "requested": data.len() });
        if let Some(reply) = &reply {
            v["reply"] = serde_json::to_value(reply).expect("records serialize");
        }
        println!("{v}");
    } else {
        let mut printer = Printer::new(
            use_color(io::stdout().is_terminal()),
            TimeStyle::Local,
            false,
        );
        match &reply {
            Some(Some(r)) => {
                let _ = printer.print(&mut io::stdout().lock(), r);
            }
            Some(None) => {}
            None => println!(
                "Sent {sent} of {} bytes to down channel {}.",
                data.len(),
                args.channel
            ),
        }
    }
    if sent < data.len() {
        return Err(format!(
            "only {sent} of {} bytes fitted in down channel {} within {:?}",
            data.len(),
            args.channel,
            args.timeout
        ));
    }
    match reply {
        Some(None) => {
            eprintln!(
                "dseg: nothing matched {:?} within {:?}",
                args.expect.unwrap_or_default(),
                args.timeout
            );
            Ok(ExitCode::from(1))
        }
        _ => Ok(ExitCode::SUCCESS),
    }
}

// ---------------------------------------------------------------------------------------
// Recordings

/// Where recordings go: `$DSEG_RTT_DIR`, or the platform's per-user state directory.
pub fn recordings_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DSEG_RTT_DIR").filter(|d| !d.is_empty()) {
        return dir.into();
    }
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty()) {
            return PathBuf::from(local).join("dseg").join("rtt");
        }
    } else if cfg!(target_os = "macos") {
        if let Some(home) = &home {
            return home.join("Library/Logs/dseg/rtt");
        }
    } else if let Some(state) = std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(state).join("dseg/rtt");
    } else if let Some(home) = &home {
        return home.join(".local/state/dseg/rtt");
    }
    std::env::temp_dir().join("dseg-rtt")
}

/// Recording files, newest first.
fn list_recordings() -> Vec<(PathBuf, std::fs::Metadata)> {
    let Ok(entries) = std::fs::read_dir(recordings_dir()) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?)))
        .collect();
    files.sort_by_key(|(_, m)| std::cmp::Reverse(m.modified().ok()));
    files
}

fn load(file: &FileArg) -> Result<(PathBuf, Recording), String> {
    let path = match &file.file {
        Some(p) => p.clone(),
        None => list_recordings()
            .into_iter()
            .next()
            .map(|(p, _)| p)
            .ok_or_else(|| {
                format!(
                    "no recordings in {}; run `dseg rtt` first or pass --recording FILE",
                    recordings_dir().display()
                )
            })?,
    };
    let recording = Recording::load(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if recording.skipped_lines > 0 {
        eprintln!(
            "dseg: skipped {} unreadable lines in {}",
            recording.skipped_lines,
            path.display()
        );
    }
    Ok((path, recording))
}

fn recordings(json: bool) -> Result<ExitCode, String> {
    let files = list_recordings();
    if json {
        let v: Vec<_> = files
            .iter()
            .map(|(p, m)| serde_json::json!({ "path": p, "bytes": m.len() }))
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&v).expect("JSON values serialize")
        );
        return Ok(ExitCode::SUCCESS);
    }
    if files.is_empty() {
        println!("No recordings in {}.", recordings_dir().display());
    }
    for (path, meta) in files {
        println!("{:>10}  {}", human_bytes(meta.len()), path.display());
    }
    Ok(ExitCode::SUCCESS)
}

fn human_bytes(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.1} GiB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MiB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{:.1} KiB", n as f64 / 1024.0),
        n => format!("{n} B"),
    }
}

fn filtered(records: Vec<Record>, filter: Option<&str>) -> Result<Vec<Record>, String> {
    let Some(filter) = filter else {
        return Ok(records);
    };
    let q = Query::parse(filter).map_err(|e| e.to_string())?;
    let ctx = Context::of(&records);
    Ok(q.run(&records, &ctx).into_iter().cloned().collect())
}

fn query(args: QueryArgs) -> Result<ExitCode, String> {
    let q = Query::parse(&args.query).map_err(|e| e.to_string())?;
    let (_, recording) = load(&args.file)?;
    let records = recording.records;
    let ctx = Context::of(&records);
    if args.count {
        println!("{}", q.count(&records, &ctx));
        return Ok(ExitCode::SUCCESS);
    }
    let limits = Limits {
        max_records: if args.limit == 0 {
            usize::MAX
        } else {
            args.limit
        },
        max_bytes: usize::MAX,
    };
    let result = run_query(&q, &records, &ctx, limits);
    let color = !args.no_color && !args.json && use_color(io::stdout().is_terminal());
    let mut printer = Printer::new(color, args.time, args.json);
    let mut out = io::stdout().lock();
    for r in &result.records {
        printer.print(&mut out, r).map_err(|e| e.to_string())?;
    }
    if result.truncated {
        eprintln!(
            "dseg: showing {} of {} matching records; use --limit 0 for all, or tail:N for the newest",
            result.records.len(),
            result.total
        );
    }
    Ok(if result.total == 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn summary(args: SummaryArgs) -> Result<ExitCode, String> {
    let (_, recording) = load(&args.file)?;
    let names = recording.channel_names();
    let records = filtered(recording.records, args.filter.as_deref())?;
    let options = SummaryOptions {
        window_s: args.window.max(1),
        ..Default::default()
    };
    let summary = summarize(&records, &names, &options);
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&summary).expect("summaries serialize")
        );
    } else {
        println!("{}", summary.to_text());
    }
    Ok(ExitCode::SUCCESS)
}

fn plot_cmd(args: PlotArgs) -> Result<ExitCode, String> {
    let source = match &args.pattern {
        Some(p) => {
            plot::Source::Pattern(regex::Regex::new(p).map_err(|e| format!("--pattern: {e}"))?)
        }
        None => plot::Source::Auto,
    };
    let (path, recording) = load(&args.file)?;
    let records = filtered(recording.records, args.filter.as_deref())?;
    let series = plot::extract(&records, &source, &args.series);
    if series.is_empty() {
        return Err(format!(
            "no numbers found in {}{}",
            path.display(),
            if args.series.is_empty() {
                String::new()
            } else {
                format!(" for {}", args.series.join(", "))
            }
        ));
    }
    if args.csv {
        print!("{}", plot::csv(&series));
        return Ok(ExitCode::SUCCESS);
    }
    // Values seen once (a clock speed in a banner) are noise next to real series, unless
    // asked for by name.
    let (series, single): (Vec<_>, Vec<_>) = series
        .into_iter()
        .partition(|s| s.points.len() > 1 || !args.series.is_empty());
    let columns = args.width.unwrap_or_else(terminal_width);
    let name_width = series
        .iter()
        .map(|s| s.name.len())
        .max()
        .unwrap_or(0)
        .min(24);
    for s in &series {
        let Some(stats) = s.stats() else { continue };
        let numbers = format!(
            "min {} max {} mean {} last {} ({} points)",
            short(stats.min),
            short(stats.max),
            short(stats.mean),
            short(stats.last),
            stats.count
        );
        if args.compact {
            let width = columns.saturating_sub(name_width + 2).clamp(10, 120);
            println!("{:<name_width$}  {}", s.name, plot::sparkline(s, width));
            println!("{:<name_width$}  {numbers}", "");
        } else {
            let width = columns.saturating_sub(12).clamp(20, 200);
            println!("{}", plot::chart(s, width, args.height.max(2)));
        }
    }
    if !single.is_empty() {
        let names: Vec<_> = single.iter().map(|s| s.name.as_str()).collect();
        eprintln!(
            "dseg: not shown, seen only once: {} (name them with --series to plot them)",
            names.join(", ")
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn short(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e12 {
        format!("{v:.0}")
    } else if v.abs() >= 100.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.3}")
    }
}

fn terminal_width() -> usize {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|c| c.parse().ok())
        .filter(|&c: &usize| c >= 20)
        .unwrap_or(100)
}

// ---------------------------------------------------------------------------------------
// Output

fn use_color(is_terminal: bool) -> bool {
    is_terminal && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
}

const RESET: &str = "\x1b[0m";
const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const BLUE: &str = "\x1b[34m";
const MAGENTA: &str = "\x1b[35m";
const CYAN: &str = "\x1b[36m";

/// Status lines on standard error, apart from the records.
struct Notes {
    color: bool,
}

impl Notes {
    fn say(&self, text: &str) {
        if self.color {
            eprintln!("{DIM}{text}{RESET}");
        } else {
            eprintln!("{text}");
        }
    }

    fn warn(&self, text: &str) {
        if self.color {
            eprintln!("{YELLOW}dseg: {text}{RESET}");
        } else {
            eprintln!("dseg: {text}");
        }
    }
}

/// Formats records as terminal lines or JSON Lines.
struct Printer {
    color: bool,
    time: TimeStyle,
    json: bool,
    first_us: Option<u64>,
    last_us: Option<u64>,
}

impl Printer {
    fn new(color: bool, time: TimeStyle, json: bool) -> Self {
        Self {
            color,
            time,
            json,
            first_us: None,
            last_us: None,
        }
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.color && !text.is_empty() {
            format!("{code}{text}{RESET}")
        } else {
            text.to_owned()
        }
    }

    fn print(&mut self, out: &mut dyn Write, r: &Record) -> io::Result<()> {
        if self.json {
            serde_json::to_writer(&mut *out, r)?;
            return out.write_all(b"\n");
        }
        writeln!(out, "{}", self.line(r))
    }

    fn line(&mut self, r: &Record) -> String {
        let first = *self.first_us.get_or_insert(r.host_time_us);
        let previous = self
            .last_us
            .replace(r.host_time_us)
            .unwrap_or(r.host_time_us);
        let mut line = String::new();
        let time = match self.time {
            TimeStyle::Local => local_time(r.host_time_us).chars().take(12).collect(),
            TimeStyle::Utc => utc_time(r.host_time_us),
            TimeStyle::Elapsed => {
                format!(
                    "{:>11.6}",
                    r.host_time_us.saturating_sub(first) as f64 / 1e6
                )
            }
            TimeStyle::Delta => {
                format!(
                    "+{:>10.6}",
                    r.host_time_us.saturating_sub(previous) as f64 / 1e6
                )
            }
            TimeStyle::None => String::new(),
        };
        if !time.is_empty() {
            line.push_str(&self.paint(DIM, &time));
            line.push(' ');
        }
        let channel = match (r.channel, r.terminal) {
            (Some(c), Some(t)) if t > 0 => format!("{c}/{t}"),
            (Some(c), _) if r.kind == Kind::Sent => format!(">{c}"),
            (Some(c), _) => c.to_string(),
            (None, _) => String::new(),
        };
        line.push_str(&self.paint(DIM, &format!("{channel:<3}")));
        line.push(' ');
        let level = match r.level {
            Some(l) => {
                let code = match l {
                    Level::Error => RED,
                    Level::Warn => YELLOW,
                    Level::Info => GREEN,
                    Level::Debug => BLUE,
                    Level::Trace => DIM,
                };
                self.paint(code, l.tag())
            }
            None => "   ".to_owned(),
        };
        line.push_str(&level);
        line.push(' ');
        let text = r.text.trim_end_matches(['\r', '\n']);
        match r.kind {
            Kind::Text | Kind::Defmt | Kind::Cbor => match (&r.styled, self.color) {
                (Some(styled), true) => {
                    line.push_str(styled.trim_end_matches(['\r', '\n']));
                    line.push_str(RESET);
                }
                _ => line.push_str(text),
            },
            Kind::Binary => line.push_str(&self.paint(DIM, text)),
            Kind::Sent => line.push_str(&self.paint(CYAN, &format!("→ {text}"))),
            Kind::Marker => {
                line.push_str(&self.paint(&format!("{BOLD}{CYAN}"), &format!("▶ {text}")))
            }
            Kind::Gap => line.push_str(&self.paint(YELLOW, &format!("⋯ {text}"))),
            Kind::Trigger => line.push_str(&self.paint(MAGENTA, &format!("⚑ {text}"))),
            Kind::Event => line.push_str(&self.paint(DIM, &format!("• {text}"))),
        }
        if r.partial {
            line.push_str(&self.paint(DIM, "…"));
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: Kind, text: &str) -> Record {
        Record::new(kind, 1_766_000_000_000_000, text)
    }

    #[test]
    fn plain_lines_have_time_channel_level_and_text() {
        let mut p = Printer::new(false, TimeStyle::Elapsed, false);
        let r = record(Kind::Text, "i2c1: timeout")
            .on_channel(0)
            .with_level(Level::Error);
        assert_eq!(p.line(&r), "   0.000000 0   ERR i2c1: timeout");
        let mut gap = record(Kind::Gap, "target reset");
        gap.host_time_us += 1_500_000;
        assert_eq!(p.line(&gap), "   1.500000         ⋯ target reset");
    }

    #[test]
    fn virtual_terminals_and_sent_lines_are_labelled() {
        let mut p = Printer::new(false, TimeStyle::None, false);
        let mut r = record(Kind::Text, "lost").on_channel(0);
        r.terminal = Some(1);
        assert_eq!(p.line(&r), "0/1     lost");
        let sent = record(Kind::Sent, "status").on_channel(0);
        assert_eq!(p.line(&sent), ">0      → status");
    }

    #[test]
    fn formats_parse_per_channel_and_default() {
        let mut config = SessionConfig::new(Locate::Address(0x2000_0000));
        parse_formats(&["1=cbor".into(), "hex".into()], &mut config).unwrap();
        assert_eq!(config.formats.get(&1), Some(&Format::Cbor));
        assert_eq!(config.default_format, Format::Hex);
        assert!(parse_formats(&["x=text".into()], &mut config).is_err());
        assert!(parse_formats(&["1=nope".into()], &mut config).is_err());
    }

    #[test]
    fn streaming_queries_reject_window_terms() {
        assert!(parse_streaming("level>=warn /oops/", "--until").is_ok());
        assert!(parse_streaming("around:/x/,1s", "--until").is_err());
    }

    #[test]
    fn probes_are_picked_by_id_serial_or_unique_part() {
        let probe = |id: &str, serial: &str| ProbeDescriptor {
            id: id.into(),
            name: "probe".into(),
            kind: ProbeKind::CmsisDap,
            vendor_id: None,
            product_id: None,
            serial_number: Some(serial.into()),
            location: None,
            session: None,
        };
        let probes = [
            probe("cmsis-dap:AAA111", "AAA111"),
            probe("cmsis-dap:BBB222", "BBB222"),
        ];
        assert_eq!(
            pick_probe(&probes, Some("BBB222")).unwrap().id.0,
            "cmsis-dap:BBB222"
        );
        assert_eq!(
            pick_probe(&probes, Some("aaa")).unwrap().id.0,
            "cmsis-dap:AAA111"
        );
        assert!(pick_probe(&probes, Some("cmsis")).is_err());
        assert!(pick_probe(&probes, None).is_err());
        assert!(pick_probe(&probes[..1], None).is_ok());
        assert!(pick_probe(&[], None).unwrap_err().contains("--sim"));
    }

    #[test]
    fn recording_names_say_what_was_recorded() {
        let sim = default_recording_path("simulated board running the demo firmware");
        assert!(sim.to_string_lossy().ends_with("_sim.jsonl"));
        let chip = default_recording_path("nRF52840 via probe-hs");
        assert!(chip.to_string_lossy().ends_with("_nRF52840.jsonl"));
    }
}
