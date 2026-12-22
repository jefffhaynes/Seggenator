//! The debug server from the command line: `dseg daemon` runs it, `dseg call` makes one API
//! call, `dseg confirm` answers confirmation requests, `dseg schema` prints the API's schema
//! and `dseg mcp` serves MCP on stdio for an agent, all over the per-user local socket.

use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::{Args, ValueEnum};
use dseg_api::rpc::{Endpoint, RpcClient};
use dseg_api::{ApiError, ClientKind, ErrorKind, registry};
use serde_json::{Value, json};

/// Options shared by the commands that talk to the daemon.
#[derive(Debug, Args)]
pub struct Connect {
    /// The daemon's socket path (a pipe name on Windows). Defaults to $DSEG_ENDPOINT, or the
    /// per-user socket.
    #[arg(long, global = true)]
    endpoint: Option<String>,
    /// Fail instead of starting a daemon when none is running.
    #[arg(long, global = true)]
    no_start: bool,
}

impl Connect {
    pub(crate) fn endpoint(&self) -> Endpoint {
        self.endpoint
            .as_deref()
            .map_or_else(Endpoint::default_for_user, Endpoint::parse)
    }
}

/// Which simulated board to offer, and what its firmware does.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum SimScenario {
    /// A simulated STM32F407 running real firmware whose ELF and sources are loaded
    /// automatically: RTT logs, then I2C errors, a hard fault (a division by zero) and a
    /// watchdog reset, every 12 seconds. Source lines, backtraces and variables work.
    Stm32f4,
    /// A generic Cortex-M4F with the same logs and faults, but no firmware symbols.
    Demo,
    /// A generic Cortex-M4F that only logs, on two RTT channels.
    Steady,
    /// A simulated STM32N6 in development boot, with no firmware running: its Cortex-M55
    /// sits behind access port 1 and it has SRAM only, so images load into RAM. For trying
    /// the STM32N6 bench script without a board.
    Stm32n6,
}

#[derive(Debug, Args)]
pub struct DaemonArgs {
    /// Where to listen: a socket path (a pipe name on Windows). Defaults to $DSEG_ENDPOINT,
    /// or the per-user socket.
    #[arg(long)]
    endpoint: Option<String>,
    /// Also offer a simulated probe and board, to try everything without hardware.
    #[arg(long, value_name = "BOARD", num_args = 0..=1, default_missing_value = "stm32f4")]
    sim: Option<SimScenario>,
    /// Do not look for USB probes.
    #[arg(long)]
    no_usb: bool,
    /// Append the journal of calls and target events to this file, as JSON Lines.
    #[arg(long)]
    journal: Option<PathBuf>,
    /// Do not capture RTT automatically.
    #[arg(long)]
    no_rtt: bool,
    /// Make agents' flash programming wait for a person's confirmation.
    #[arg(long)]
    confirm_writes: bool,
    /// Seconds a client may hold control of a session without using it.
    #[arg(long, default_value_t = 120)]
    lease_idle: u64,
    /// A CMSIS-Pack describing chips outside the built-in families: a .pack file, an
    /// unpacked pack, a .pdsc file, or a directory of packs (repeatable). Searched before
    /// the packs installed in the CMSIS pack root.
    #[arg(long, value_name = "PATH")]
    pack: Vec<PathBuf>,
    /// Stop the debug server that is running instead of starting one, such as before or
    /// after updating dseg. The next dseg command that needs one starts it again.
    #[arg(long)]
    stop: bool,
    /// With --stop: stop it even while sessions are open or other programs use it. Only at
    /// an interactive terminal.
    #[arg(long, requires = "stop")]
    force: bool,
    /// Set by the dseg commands that start a debug server because none is running.
    #[arg(long, hide = true)]
    background: bool,
}

/// Who a call is attributed to.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Kind {
    Person,
    Agent,
    App,
}

#[derive(Debug, Args)]
pub struct CallArgs {
    /// The method, such as "session.open" or "core.run_until"; `dseg schema --list` lists them.
    method: String,
    /// Parameters as a JSON object, or "-" to read them from stdin. Defaults to {}.
    params: Option<String>,
    /// Print the whole answer, state block included, as one JSON object.
    #[arg(long)]
    json: bool,
    /// Who is calling. Defaults to "person" at an interactive terminal and "agent"
    /// otherwise; "person" is only accepted at an interactive terminal.
    #[arg(long = "as")]
    kind: Option<Kind>,
    /// The name the journal attributes the call to.
    #[arg(long)]
    name: Option<String>,
    #[command(flatten)]
    connect: Connect,
}

#[derive(Debug, Args)]
pub struct ConfirmArgs {
    /// The confirmation to answer, such as "cfm:3". Left out, lists the pending ones.
    confirmation: Option<String>,
    /// Refuse it instead of granting it.
    #[arg(long)]
    refuse: bool,
    #[command(flatten)]
    connect: Connect,
}

#[derive(Debug, Args)]
pub struct SchemaArgs {
    /// Print only this method's parameters and result.
    #[arg(long)]
    method: Option<String>,
    /// List the methods with their tiers and summaries instead.
    #[arg(long)]
    list: bool,
}

#[derive(Debug, Args)]
pub struct McpArgs {
    /// Offer every API method as a tool, not only the task-level tools.
    #[arg(long)]
    full: bool,
    #[command(flatten)]
    connect: Connect,
}

pub(crate) fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the async runtime: {e}"))
}

pub fn daemon(args: DaemonArgs) -> Result<ExitCode, String> {
    if args.stop {
        return stop(args);
    }
    let program = dseg_server::ProgramFile::current();
    runtime()?.block_on(async move {
        let endpoint = args
            .endpoint
            .as_deref()
            .map_or_else(Endpoint::default_for_user, Endpoint::parse);
        let engine = dseg_engine::Engine::new(dseg_engine::EngineConfig {
            usb: !args.no_usb,
            ..Default::default()
        });
        use dseg_server::sim::{Demo, Scenario};
        let demo = match args.sim {
            None => None,
            Some(SimScenario::Steady) => Some(Demo::with_engine(engine.clone(), Scenario::Steady)),
            Some(SimScenario::Demo) => Some(Demo::with_engine(engine.clone(), Scenario::Demo)),
            Some(SimScenario::Stm32n6) => {
                use dseg_engine::sim::{SimChip, SimTarget};
                engine.add_simulator(SimTarget::with_chip(SimChip::Stm32N6));
                None
            }
            Some(SimScenario::Stm32f4) => {
                let dir = std::env::temp_dir().join(format!("dseg-demo-{}", std::process::id()));
                let demo = Demo::stm32f4(engine.clone(), Scenario::Demo, &dir).map_err(|e| {
                    format!(
                        "cannot write the simulated board's firmware to {}: {e}",
                        dir.display()
                    )
                })?;
                Some(demo)
            }
        };
        let images = demo
            .as_ref()
            .and_then(|d| Some((d.simulator.id.clone(), d.image.clone()?)))
            .into_iter()
            .collect();
        let server = dseg_server::Server::new(
            engine,
            dseg_server::ServerConfig {
                journal_path: args.journal,
                rtt: !args.no_rtt,
                confirm_writes: args.confirm_writes,
                lease_idle: Duration::from_secs(args.lease_idle),
                images,
                packs: args.pack,
                process: Some(dseg_server::ServerProcess {
                    background: args.background,
                    program,
                }),
                ..Default::default()
            },
        );
        eprintln!("dsegd: listening on {endpoint}");
        let api: Arc<dyn dseg_api::Api> = Arc::new(server.clone());
        let (on_came, on_gone) = (server.clone(), server.clone());
        let came = move |id| on_came.client_connected(id);
        let served = tokio::select! {
            r = endpoint.serve_with(api, came, move |id| on_gone.client_gone(id)) => {
                r.map_err(|e| (e.kind() != std::io::ErrorKind::AddrInUse, e.to_string()))
            }
            () = stop_signal() => Ok(()),
            () = server.stopped() => Ok(()),
        };
        // Nothing listens from here on. The socket goes first, because another debug server
        // can take its place as soon as this one stops answering. One that belongs to a
        // server that was already running stays.
        #[cfg(unix)]
        if !matches!(served, Err((false, _))) {
            let Endpoint::Unix(path) = &endpoint;
            let _ = std::fs::remove_file(path);
        }
        eprintln!("dsegd: closing sessions");
        server.shutdown().await;
        drop(demo);
        served.map(|()| ExitCode::SUCCESS).map_err(|(_, e)| e)
    })
}

/// Waits for Ctrl-C, or on Unix also for SIGTERM, so the daemon closes its sessions and
/// removes its socket either way.
pub(crate) async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Connects to the daemon, starting one in the background if none answers.
pub(crate) async fn connect(c: &Connect) -> Result<RpcClient, String> {
    let endpoint = c.endpoint();
    if let Some(client) = connect_current(&endpoint, !c.no_start).await {
        return Ok(client);
    }
    if c.no_start {
        return Err(format!(
            "no debug server is running on {endpoint}; start one with `dseg daemon`"
        ));
    }
    start_daemon(&endpoint)?;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Ok(client) = endpoint.connect().await {
            return Ok(client);
        }
    }
    Err(format!(
        "started `dseg daemon` but it is not answering on {endpoint}; see its log next to the socket"
    ))
}

/// Connects to the debug server on `endpoint`, or returns `None` when none answers.
///
/// One left over from before dseg was updated is stopped first when nothing uses it and
/// `replace` allows, and `None` returned, so that the caller starts the new version. One
/// that is in use is left running, with a warning.
pub(crate) async fn connect_current(endpoint: &Endpoint, replace: bool) -> Option<RpcClient> {
    static WARNED: std::sync::Once = std::sync::Once::new();
    let client = endpoint.connect().await.ok()?;
    let Some(server) = left_over(&client).await else {
        return Some(client);
    };
    let why = if replace {
        match client
            .request("server.stop", json!({"background_only": true}))
            .await
        {
            Ok(_) => {
                if wait_until_gone(&client).await {
                    eprintln!("dseg: stopped {server}");
                    return None;
                }
                "it did not stop when asked".to_owned()
            }
            // Servers from before server.stop existed.
            Err(e) if e.kind == ErrorKind::MethodNotFound => "it can't be asked to stop".to_owned(),
            Err(e) => e.message,
        }
    } else {
        "--no-start was given".to_owned()
    };
    WARNED.call_once(|| {
        eprintln!(
            "dseg: warning: still using {server}, because {why}; some calls may fail. Stop it with \
             `dseg daemon --stop` (or end its process) and run this again"
        );
    });
    Some(client)
}

/// What a debug server that is older than this program is, in words, or `None` for one that
/// is not older.
async fn left_over(client: &RpcClient) -> Option<String> {
    let about = client
        .request("api.describe", json!({"namespace": "api"}))
        .await
        .ok()?;
    let name = about.get("server")?.as_str()?;
    let theirs = version_in(name)?;
    let ours = version_in(env!("CARGO_PKG_VERSION"))?;
    if theirs < ours {
        return Some(format!(
            "the debug server of an older version ({name}; this is dseg {})",
            env!("CARGO_PKG_VERSION")
        ));
    }
    let replaced = about.get("outdated").and_then(Value::as_bool) == Some(true);
    (theirs == ours && replaced).then(|| {
        format!("a debug server ({name}) that was running before its program file was replaced")
    })
}

/// The version at the end of a server's name, such as "dsegd 0.1.0".
fn version_in(name: &str) -> Option<[u64; 3]> {
    let version = name.split_whitespace().last()?;
    let mut numbers = version
        .split(['-', '+'])
        .next()?
        .split('.')
        .map(|n| n.parse().ok());
    let version = [numbers.next()??, numbers.next()??, numbers.next()??];
    numbers.next().is_none().then_some(version)
}

/// Waits for a server that was asked to stop to end, which closes the connection, and
/// returns whether it did.
async fn wait_until_gone(client: &RpcClient) -> bool {
    let deadline = std::time::Instant::now() + STOP_TIMEOUT;
    while std::time::Instant::now() < deadline {
        let asked = client.request("api.describe", json!({"namespace": "api"}));
        match tokio::time::timeout(STOP_TIMEOUT, asked).await {
            Ok(Err(e)) if e.kind == ErrorKind::Transport => return true,
            _ => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
    false
}

/// How long a server that was asked to stop has to close its sessions and end.
const STOP_TIMEOUT: Duration = Duration::from_secs(20);

/// `dseg daemon --stop`: stops the debug server that is running, if one is.
fn stop(args: DaemonArgs) -> Result<ExitCode, String> {
    if args.force && !interactive() {
        return Err(
            "`--force` ends what others are doing, so it needs an interactive terminal".into(),
        );
    }
    let endpoint = args
        .endpoint
        .as_deref()
        .map_or_else(Endpoint::default_for_user, Endpoint::parse);
    runtime()?.block_on(async move {
        let Ok(client) = endpoint.connect().await else {
            println!("No debug server is running on {endpoint}.");
            return Ok(ExitCode::SUCCESS);
        };
        let kind = if interactive() {
            ClientKind::Person
        } else {
            ClientKind::Agent
        };
        identify(&client, kind, "dseg daemon --stop").await?;
        match client
            .request("server.stop", json!({"force": args.force}))
            .await
        {
            Ok(_) if wait_until_gone(&client).await => {
                println!("Stopped the debug server on {endpoint}.");
                Ok(ExitCode::SUCCESS)
            }
            Ok(_) => Err(format!(
                "the debug server on {endpoint} was asked to stop but is still running after {} s",
                STOP_TIMEOUT.as_secs()
            )),
            Err(e) if e.kind == ErrorKind::MethodNotFound => Err(format!(
                "the debug server on {endpoint} is from an older version, which can't be asked \
                 to stop; end its `dseg daemon` process instead"
            )),
            Err(e) => {
                print_error(&e, false);
                Ok(ExitCode::FAILURE)
            }
        }
    })
}

/// Starts `dseg daemon` detached from this terminal, logging next to its socket.
pub(crate) fn start_daemon(endpoint: &Endpoint) -> Result<(), String> {
    let exe =
        std::env::current_exe().map_err(|e| format!("cannot find the dseg executable: {e}"))?;
    let log_dir = match endpoint {
        #[cfg(unix)]
        Endpoint::Unix(path) => path.parent().map(PathBuf::from),
        #[allow(unreachable_patterns)]
        _ => None,
    }
    .unwrap_or_else(std::env::temp_dir);
    let _ = std::fs::create_dir_all(&log_dir);
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir.join("dsegd.log"))
        .map_err(|e| format!("cannot open the daemon's log: {e}"))?;
    let mut command = std::process::Command::new(exe);
    command
        .arg("daemon")
        .arg("--endpoint")
        .arg(endpoint.to_string())
        .arg("--background")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        // A console of its own, with no window: Ctrl+C in the terminal that started it, or
        // closing that terminal, then does not stop it, and starting it from a program
        // without a console (a desktop shortcut) does not open a console window.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("cannot start `dseg daemon`: {e}"))
}

pub(crate) fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Says who this connection is.
pub(crate) async fn identify(
    client: &RpcClient,
    kind: ClientKind,
    name: &str,
) -> Result<(), String> {
    client
        .hello(name, kind)
        .await
        .map(|_| ())
        .map_err(|e| e.message)
}

fn print_error(e: &ApiError, as_json: bool) {
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({"error": e})).unwrap_or_default()
        );
        return;
    }
    eprintln!("error ({}): {}", e.kind.as_str(), e.message);
    if let Some(h) = &e.hint {
        eprintln!("hint: {h}");
    }
    for n in &e.next {
        eprintln!("next: dseg call {} '{}'  # {}", n.method, n.params, n.why);
    }
}

/// Longest data block printed under a summary; longer answers point at `--json`.
const DATA_LINES: usize = 60;

fn print_answer(v: &Value) {
    if let Some(s) = v.get("summary").and_then(Value::as_str) {
        println!("{s}");
    }
    if let Some(object) = v.as_object() {
        // Multi-line text, such as a hex dump or source lines, reads better
        // as itself than as an escaped JSON string, so it is printed last.
        let mut data = serde_json::Map::new();
        let mut blocks = Vec::new();
        for (k, v) in object {
            match v {
                _ if matches!(k.as_str(), "summary" | "state" | "next") => {}
                Value::String(text) if text.contains('\n') => blocks.push(text.as_str()),
                _ => {
                    data.insert(k.clone(), v.clone());
                }
            }
        }
        let mut text = if data.is_empty() {
            String::new()
        } else {
            serde_json::to_string_pretty(&Value::Object(data)).unwrap_or_default() + "\n"
        };
        for block in blocks {
            text.push_str(block);
            if !block.ends_with('\n') {
                text.push('\n');
            }
        }
        let lines = text.lines().count();
        if lines <= DATA_LINES {
            print!("{text}");
        } else {
            println!("({lines} lines of data; add --json to see them.)");
        }
    }
    if let Some(next) = v.get("next").and_then(Value::as_array) {
        for n in next {
            println!(
                "next: dseg call {} '{}'  # {}",
                n["method"].as_str().unwrap_or(""),
                n["params"],
                n["why"].as_str().unwrap_or("")
            );
        }
    }
}

pub fn call(args: CallArgs) -> Result<ExitCode, String> {
    let params: Value = match args.params.as_deref() {
        None => json!({}),
        Some("-") => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|e| format!("cannot read parameters from stdin: {e}"))?;
            // Windows PowerShell starts what it pipes to a program with a byte order mark
            // when the console uses UTF-8.
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            serde_json::from_str(text).map_err(|e| format!("the parameters are not JSON: {e}"))?
        }
        Some(text) => serde_json::from_str(text).map_err(|e| {
            format!("the parameters are not JSON: {e}; write them as an object, such as '{{\"core\": 0}}'")
        })?,
    };
    let kind = match args.kind {
        Some(Kind::Person) if !interactive() => {
            return Err("`--as person` needs an interactive terminal".into());
        }
        Some(Kind::Person) => ClientKind::Person,
        Some(Kind::Agent) => ClientKind::Agent,
        Some(Kind::App) => ClientKind::App,
        None if interactive() => ClientKind::Person,
        None => ClientKind::Agent,
    };
    let name = args.name.clone().unwrap_or_else(|| match kind {
        ClientKind::Person => std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_else(|_| "person".into()),
        _ => "dseg-cli".into(),
    });
    runtime()?.block_on(async move {
        let client = connect(&args.connect).await?;
        identify(&client, kind, &name).await?;
        match client.request(&args.method, params).await {
            Ok(v) => {
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                } else {
                    print_answer(&v);
                }
                Ok(ExitCode::SUCCESS)
            }
            Err(e) => {
                print_error(&e, args.json);
                Ok(ExitCode::FAILURE)
            }
        }
    })
}

pub fn confirm(args: ConfirmArgs) -> Result<ExitCode, String> {
    if !interactive() {
        return Err(
            "`dseg confirm` answers for a person, so it runs only at an interactive terminal"
                .into(),
        );
    }
    runtime()?.block_on(async move {
        let client = connect(&args.connect).await?;
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_else(|_| "person".into());
        identify(&client, ClientKind::Person, &user).await?;
        let pending = client
            .request("confirm.list", json!({}))
            .await
            .map_err(|e| e.message)?;
        let list = pending["pending"].as_array().cloned().unwrap_or_default();
        let Some(wanted) = args.confirmation else {
            if list.is_empty() {
                println!("No confirmations are waiting.");
            }
            for c in &list {
                println!(
                    "{}  {} ({})  expires in {} s\n    {}",
                    c["confirmation"].as_str().unwrap_or(""),
                    c["method"].as_str().unwrap_or(""),
                    c["tier"].as_str().unwrap_or(""),
                    c["expires_in_s"],
                    c["prompt"].as_str().unwrap_or("")
                );
            }
            return Ok(ExitCode::SUCCESS);
        };
        let handle = if wanted.starts_with("cfm:") {
            wanted.clone()
        } else {
            format!("cfm:{wanted}")
        };
        let Some(request) = list.iter().find(|c| c["confirmation"] == handle.as_str()) else {
            return Err(format!(
                "{handle} is not waiting; `dseg confirm` lists the pending ones"
            ));
        };
        let verb = if args.refuse { "Refuse" } else { "Allow" };
        print!(
            "{} wants to {}.\n{verb} it? Type yes: ",
            request["method"].as_str().unwrap_or("a call"),
            request["prompt"]
                .as_str()
                .unwrap_or("")
                .trim_end_matches('.')
        );
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        std::io::stdin()
            .read_line(&mut answer)
            .map_err(|e| e.to_string())?;
        if answer.trim() != "yes" {
            println!("Nothing was decided.");
            return Ok(ExitCode::FAILURE);
        }
        match client
            .request(
                "confirm.grant",
                json!({"confirmation": handle, "refuse": args.refuse}),
            )
            .await
        {
            Ok(v) => {
                print_answer(&v);
                Ok(ExitCode::SUCCESS)
            }
            Err(e) => {
                print_error(&e, false);
                Ok(ExitCode::FAILURE)
            }
        }
    })
}

pub fn schema(args: SchemaArgs) -> Result<ExitCode, String> {
    if args.list {
        for m in registry::METHODS {
            println!(
                "{:<22} {:<12} {}",
                m.name,
                format!("{:?}", m.tier).to_lowercase(),
                m.summary
            );
        }
        return Ok(ExitCode::SUCCESS);
    }
    let out = match args.method {
        None => dseg_api::schema::document(),
        Some(name) => {
            let Some(m) = registry::find(&name) else {
                return Err(format!(
                    "there is no method {name:?}; `dseg schema --list` lists them"
                ));
            };
            json!({
                "name": m.name,
                "tier": m.tier,
                "description": m.description(),
                "idempotent": m.idempotent,
                "params": dseg_api::schema::inline(m.params_schema).to_value(),
                "result": dseg_api::schema::inline(m.result_schema).to_value(),
            })
        }
    };
    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    Ok(ExitCode::SUCCESS)
}

pub fn mcp(args: McpArgs) -> Result<ExitCode, String> {
    runtime()?.block_on(async move {
        let api = connect(&args.connect).await?;
        let person = connect(&args.connect).await?;
        identify(
            &person,
            ClientKind::Person,
            "person, through the MCP client",
        )
        .await?;
        let toolset = if args.full {
            dseg_mcp::Toolset::Full
        } else {
            dseg_mcp::Toolset::Task
        };
        dseg_mcp::McpServer::new(Arc::new(api), toolset)
            .with_person_api(Arc::new(person))
            .serve_stdio()
            .await
            .map_err(|e| format!("MCP: {e}"))?;
        Ok(ExitCode::SUCCESS)
    })
}
