//! `dseg app`: the debugger's graphical app.
//!
//! The command serves the web app on a loopback port and opens it in a window of its own:
//! Chrome, Edge or Chromium in app mode when one is installed, otherwise a tab of the
//! default browser. Each app window is a client of the debug server (`dseg daemon`), which
//! is started if it is not running, so the app, agents using `dseg mcp` and `dseg call` all
//! see the same probes and sessions. With `--sim` the app runs a debug server of its own
//! with a simulated board instead.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::Args;
use dseg_api::rpc::Endpoint;
use dseg_server::sim::{Demo, Scenario};

use crate::server::SimScenario;
use dseg_server::{Server, ServerConfig};
use dseg_web::{Backend, Connector, OnDisconnect, ServerStream, WebOptions};

/// The port the app listens on when it is free. The front end's development server
/// (`npm run dev` in `app/`) forwards its API calls here.
const DEFAULT_PORT: u16 = 7878;

const EXAMPLES: &str = "\
Examples:
  dseg app                       the probes on this computer, shared with agents
  dseg app --sim                 try it with a simulated board, no hardware needed
  dseg app --sim demo            a simpler simulated board, without firmware symbols
  dseg app --view console        open straight into the RTT console
  dseg app --view flash          open straight into the flasher
  dseg app --no-open             print the address and open it yourself
  dseg app --exit-when-closed    stop when the last app page closes, even a browser tab
  dseg app --sim --no-open --dev-origin http://localhost:5173
                                serve the API to the front end's development server

`dseg app` uses the debug server that `dseg mcp` and `dseg call` use, starting it if it is not
running, so a person in the app and an agent share the same sessions. `--sim` instead runs
a simulated board that only this app sees; to share one with an agent, run
`dseg daemon --sim` and then `dseg app`.

The window is Chrome, Edge or Chromium in app mode when one is installed (set
DSEG_APP_BROWSER to the path of another Chromium-based browser), otherwise a tab of the
default browser. Closing the window stops the app; so does Ctrl+C. The debug server keeps
running for other clients. A tab, or a window that a browser already running took over,
cannot be followed; `--exit-when-closed` then stops the app once no page of it has been
open for 10 seconds. The desktop shortcuts that the installers add start the app that way.";

/// Arguments of `dseg app`.
#[derive(Debug, Args)]
#[command(after_help = EXAMPLES)]
pub struct AppArgs {
    /// Run a simulated board in a debug server of the app's own, instead of using the shared
    /// debug server. The default board is an STM32F407 with real firmware and symbols.
    #[arg(
        long,
        value_name = "BOARD",
        num_args = 0..=1,
        default_missing_value = "stm32f4",
        conflicts_with_all = ["endpoint", "no_start"]
    )]
    sim: Option<SimScenario>,
    /// The debug server's socket path (a pipe name on Windows). Defaults to $DSEG_ENDPOINT,
    /// or the per-user socket.
    #[arg(long)]
    endpoint: Option<String>,
    /// Fail instead of starting a debug server when none is running.
    #[arg(long)]
    no_start: bool,
    /// Port to listen on, on 127.0.0.1. Default: 7878, or any free port if that is taken.
    #[arg(long)]
    port: Option<u16>,
    /// Print the address instead of opening a window.
    #[arg(long)]
    no_open: bool,
    /// Open a tab in the default browser instead of an app window.
    #[arg(long, conflicts_with = "no_open")]
    in_browser: bool,
    /// Also accept the API from pages served at this origin, such as the front end's
    /// development server. Repeatable.
    #[arg(long, value_name = "ORIGIN")]
    dev_origin: Vec<String>,
    /// Serve the app from this folder instead of the copy built into dseg.
    #[arg(long, value_name = "DIR")]
    assets_dir: Option<PathBuf>,
    /// The view to open with. Default: the one shown last.
    #[arg(long, value_enum)]
    view: Option<StartView>,
    /// Stop once no page of the app has been open for 10 seconds, or when none has opened
    /// within two minutes, even when the window cannot be followed (a browser tab, or a
    /// window that a browser already running took over). For starting the app where nobody
    /// can press Ctrl+C, such as a desktop shortcut.
    #[arg(long)]
    exit_when_closed: bool,
}

/// Views the app can open with.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum StartView {
    /// The RTT console: log lines, terminal and plots.
    Console,
    /// Source, call stack, variables, registers and memory.
    Debug,
    /// Flashing firmware.
    Flash,
    /// Probes and targets.
    Probes,
    /// What agents and other clients did.
    Activity,
}

impl StartView {
    fn name(self) -> &'static str {
        match self {
            StartView::Console => "console",
            StartView::Debug => "debug",
            StartView::Flash => "flash",
            StartView::Probes => "probes",
            StartView::Activity => "activity",
        }
    }
}

/// Runs `dseg app` until the window closes or Ctrl+C.
pub fn run(args: AppArgs) -> Result<ExitCode, String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("dseg-app")
        .build()
        .map_err(|e| format!("cannot start: {e}"))?;
    runtime.block_on(serve(args))
}

/// A debug server running inside this process, for `--sim`.
struct Private {
    server: Server,
    /// The simulated board's firmware runs while this lives.
    _demo: Demo,
}

async fn serve(args: AppArgs) -> Result<ExitCode, String> {
    if args.assets_dir.is_none() && !dseg_web::has_embedded_app() {
        eprintln!(
            "dseg: this build of dseg does not include the app; build it with `npm ci && npm run build` \
             in app/ and rebuild dseg, or pass --assets-dir app/dist"
        );
    }

    let (backend, private) = if let Some(board) = args.sim {
        let demo = match board {
            SimScenario::Stm32f4 => {
                // The board writes its firmware's ELF and sources here, and removes them
                // when it is dropped.
                let dir =
                    std::env::temp_dir().join(format!("dseg-app-demo-{}", std::process::id()));
                let engine = dseg_engine::Engine::new(dseg_engine::EngineConfig {
                    usb: false,
                    ..Default::default()
                });
                Demo::stm32f4(engine, Scenario::Demo, &dir).map_err(|e| {
                    format!(
                        "cannot write the simulated board's firmware to {}: {e}",
                        dir.display()
                    )
                })?
            }
            SimScenario::Demo => Demo::start(Scenario::Demo),
            SimScenario::Steady => Demo::start(Scenario::Steady),
            SimScenario::Stm32n6 => {
                return Err(
                    "the simulated STM32N6 runs no firmware, so the app has nothing to show; \
                     use it with `dseg daemon --sim stm32n6`"
                        .into(),
                );
            }
        };
        let images = demo
            .image
            .clone()
            .map(|elf| (demo.simulator.id.clone(), elf))
            .into_iter()
            .collect();
        let server = Server::new(
            demo.engine.clone(),
            ServerConfig {
                name: format!("dseg app {}", env!("CARGO_PKG_VERSION")),
                images,
                ..ServerConfig::default()
            },
        );
        let api: Arc<dyn dseg_api::api::Api> = Arc::new(server.clone());
        (
            Backend::Local(api),
            Some(Private {
                server,
                _demo: demo,
            }),
        )
    } else {
        let endpoint = args
            .endpoint
            .as_deref()
            .map_or_else(Endpoint::default_for_user, Endpoint::parse);
        let daemon = Daemon {
            endpoint,
            start: !args.no_start,
            starting: Arc::default(),
        };
        // A server left over from before dseg was updated makes way for the new one.
        drop(crate::server::connect_current(&daemon.endpoint, daemon.start).await);
        // Reach the server now, so a problem shows here rather than as a blank window.
        drop(daemon.open().await?);
        eprintln!("dseg app: using the debug server on {}", daemon.endpoint);
        let daemon = Arc::new(daemon);
        let connector = Connector(Arc::new(move || {
            let daemon = daemon.clone();
            Box::pin(async move { daemon.open().await.map_err(io::Error::other) })
        }));
        (Backend::Remote(connector), None)
    };

    let on_disconnect = private.as_ref().map(|p| {
        let server = p.server.clone();
        OnDisconnect(Arc::new(move |client| server.client_gone(client)))
    });
    let options = |port: u16| WebOptions {
        addr: SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        extra_origins: args.dev_origin.clone(),
        assets_dir: args.assets_dir.clone(),
        on_disconnect: on_disconnect.clone(),
        ..WebOptions::default()
    };
    let web = match args.port {
        Some(port) => dseg_web::serve(backend, options(port)).await,
        None => match dseg_web::serve(backend.clone(), options(DEFAULT_PORT)).await {
            Err(dseg_web::WebError::Bind { .. }) => dseg_web::serve(backend, options(0)).await,
            other => other,
        },
    }
    .map_err(|e| e.to_string())?;

    // The page reads the view from the fragment, beside the token.
    let view = args
        .view
        .map_or(String::new(), |v| format!("&view={}", v.name()));
    let url = format!("{}{view}", web.url());
    eprintln!("dseg app: {url}");
    for origin in &args.dev_origin {
        eprintln!(
            "dseg app: development front end at {}/#token={}{view}",
            origin.trim_end_matches('/'),
            web.token()
        );
    }
    if args.sim.is_some() {
        eprintln!("dseg app: simulated board running demo firmware, seen only by this app");
    }

    let (mut window, launch_file) = if args.no_open {
        (None, None)
    } else {
        open(&url, args.in_browser)
    };
    match &window {
        Some(Opened::Window(_)) => eprintln!("dseg app: close the window or press Ctrl+C to stop"),
        _ if args.exit_when_closed => {
            eprintln!("dseg app: close the app's pages or press Ctrl+C to stop")
        }
        _ => eprintln!("dseg app: press Ctrl+C to stop"),
    }
    if let Some(file) = launch_file.clone() {
        // The page holds the token. The browser has read it long before this; reloading the
        // app does not need it.
        tokio::spawn(async move {
            tokio::time::sleep(LAUNCH_PAGE_LIFETIME).await;
            let _ = std::fs::remove_file(file);
        });
    }

    let pages = web.open_pages();
    let window_closed = tokio::select! {
        _ = tokio::signal::ctrl_c() => false,
        () = terminated() => false,
        () = wait_for_window(&mut window) => true,
        // The window, if one is followed, may still be open on another page.
        () = pages_closed(pages), if args.exit_when_closed => false,
    };

    eprintln!("dseg app: stopping");
    if !window_closed && let Some(Opened::Window(child)) = &mut window {
        close_window(child).await;
    }
    if let Some(file) = launch_file {
        let _ = std::fs::remove_file(file);
    }
    // Upgraded WebSocket connections can outlive a graceful stop, so it gets a deadline.
    let _ = tokio::time::timeout(Duration::from_secs(2), web.shutdown()).await;
    if let Some(p) = private {
        p.server.shutdown().await;
    }
    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------------------
// The shared debug server

/// The debug server the app's windows connect to.
struct Daemon {
    endpoint: Endpoint,
    /// Start a debug server when none answers.
    start: bool,
    /// Held while starting one, so windows connecting at once start only one.
    starting: Arc<tokio::sync::Mutex<()>>,
}

impl Daemon {
    /// Opens a connection of its own to the debug server, starting the server first if
    /// none answers and starting is allowed.
    async fn open(&self) -> Result<ServerStream, String> {
        if let Ok(stream) = connect(&self.endpoint).await {
            return Ok(stream);
        }
        if !self.start {
            return Err(format!(
                "no debug server is running on {}; start one with `dseg daemon`",
                self.endpoint
            ));
        }
        let _one = self.starting.lock().await;
        if let Ok(stream) = connect(&self.endpoint).await {
            return Ok(stream);
        }
        crate::server::start_daemon(&self.endpoint)?;
        eprintln!("dseg app: started a debug server on {}", self.endpoint);
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if let Ok(stream) = connect(&self.endpoint).await {
                return Ok(stream);
            }
        }
        Err(format!(
            "started `dseg daemon` but it is not answering on {}; see its log next to the socket",
            self.endpoint
        ))
    }
}

/// A raw connection to a debug server: the app relays its own JSON-RPC lines over it.
async fn connect(endpoint: &Endpoint) -> io::Result<ServerStream> {
    match endpoint {
        #[cfg(unix)]
        Endpoint::Unix(path) => {
            let (r, w) = tokio::net::UnixStream::connect(path).await?.into_split();
            Ok((Box::new(r), Box::new(w)))
        }
        #[cfg(windows)]
        Endpoint::Pipe(name) => {
            use tokio::net::windows::named_pipe::ClientOptions;
            // All of the server's pipe instances can be busy for a moment while it makes
            // the next one.
            const ERROR_PIPE_BUSY: i32 = 231;
            let mut tries = 0;
            let pipe = loop {
                match ClientOptions::new().open(name) {
                    Ok(pipe) => break pipe,
                    Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries < 40 => {
                        tries += 1;
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                    Err(e) => return Err(e),
                }
            };
            let (r, w) = tokio::io::split(pipe);
            Ok((Box::new(r), Box::new(w)))
        }
    }
}

// ---------------------------------------------------------------------------------------
// The window

/// Waits for a request to stop, such as `kill` sends, so the app stops as tidily as on
/// Ctrl+C. Never returns on systems without one.
async fn terminated() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            term.recv().await;
            return;
        }
    }
    std::future::pending::<()>().await;
}

/// How long the page that forwards the browser to the app, with the token in it, is kept.
const LAUNCH_PAGE_LIFETIME: Duration = Duration::from_secs(30);

/// With `--exit-when-closed`, how long the app waits for a page to come back after the last
/// one closed. Reloading a page closes its socket and opens a new one well within this.
const PAGES_GONE_GRACE: Duration = Duration::from_secs(10);

/// With `--exit-when-closed`, how long the app waits for its first page, which covers a
/// browser's slow first start.
const FIRST_PAGE_DEADLINE: Duration = Duration::from_secs(120);

/// How the app was opened.
enum Opened {
    /// A browser process of our own, in app mode, whose exit means the window closed. Boxed
    /// because a `Child` is several hundred bytes on Windows, against nothing for `Tab`.
    Window(Box<tokio::process::Child>),
    /// A tab in the default browser, which we cannot follow.
    Tab,
}

/// Opens the app in an app-mode window, or else in the default browser, and answers how,
/// with the launch page written for it, if any. Failure is not fatal: the address is
/// printed either way.
fn open(url: &str, in_browser: bool) -> (Option<Opened>, Option<PathBuf>) {
    let (target, launch_file) = match launch_page(url) {
        Some(path) => (file_url(&path), Some(path)),
        None => (url.to_owned(), None),
    };
    (open_target(&target, in_browser), launch_file)
}

fn open_target(target: &str, in_browser: bool) -> Option<Opened> {
    if !in_browser && let Some(browser) = find_browser() {
        let profile = state_dir().join("app-window");
        let _ = std::fs::create_dir_all(&profile);
        let mut command = tokio::process::Command::new(&browser);
        command
            .arg(format!("--app={target}"))
            .arg(format!("--user-data-dir={}", profile.display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--window-size=1440,900",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        match command.spawn() {
            Ok(child) => return Some(Opened::Window(Box::new(child))),
            Err(e) => eprintln!("dseg app: cannot start {}: {e}", browser.display()),
        }
    }
    let status = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", target])
            .status()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(target).status()
    } else {
        std::process::Command::new("xdg-open").arg(target).status()
    };
    match status {
        Ok(s) if s.success() => Some(Opened::Tab),
        _ => {
            eprintln!("dseg app: cannot open a browser; open the address above");
            None
        }
    }
}

/// Waits until the app window's browser process exits, or forever when there is no window
/// to follow. A browser that hands the window to an instance already running on the same
/// profile exits at once; then the window cannot be followed and only Ctrl+C stops the app.
async fn wait_for_window(window: &mut Option<Opened>) {
    if let Some(Opened::Window(child)) = window {
        let started = Instant::now();
        if child.wait().await.is_ok() && started.elapsed() > Duration::from_secs(3) {
            return;
        }
    }
    std::future::pending::<()>().await;
}

/// Waits until a page of the app has connected and then none has been connected for
/// [`PAGES_GONE_GRACE`], or until no page has connected within [`FIRST_PAGE_DEADLINE`].
/// Never returns if the server stops counting, as it does once it has stopped.
async fn pages_closed(mut pages: tokio::sync::watch::Receiver<usize>) {
    let first = tokio::time::timeout(FIRST_PAGE_DEADLINE, pages.wait_for(|&n| n > 0)).await;
    match first.map(|seen| seen.is_ok()) {
        Err(_) => return,
        Ok(false) => std::future::pending::<()>().await,
        Ok(true) => {}
    }
    loop {
        if pages.wait_for(|&n| n == 0).await.is_err() {
            std::future::pending::<()>().await;
        }
        let back = tokio::time::timeout(PAGES_GONE_GRACE, pages.wait_for(|&n| n > 0)).await;
        match back.map(|seen| seen.is_ok()) {
            Err(_) => return,
            Ok(false) => std::future::pending::<()>().await,
            Ok(true) => {}
        }
    }
}

/// Closes the app window the way its close button would, so the browser profile is left in
/// order for the next start, and forces it if the browser has not gone after two seconds.
async fn close_window(child: &mut tokio::process::Child) {
    // No id means the process has already exited.
    let Some(pid) = child.id() else { return };
    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(pid) {
        // SAFETY: kill() only sends a signal; `pid` is our own child, which has not been
        // reaped (its id is still known), so the number cannot name another process.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
    }
    #[cfg(windows)]
    {
        // Without /F, taskkill asks the process's windows to close.
        let _ = tokio::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await;
    }
    if tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        let _ = child.start_kill();
    }
}

/// Writes the page to hand the browser: a file only this user can read that forwards to
/// the app, so the token does not appear in the process list where other users can see it.
/// None when it cannot be written; then the browser gets the address itself.
fn launch_page(url: &str) -> Option<PathBuf> {
    let dir = state_dir();
    let path = dir.join("app-open.html");
    let html = format!(
        "<!doctype html><meta charset=utf-8><title>Opening dseg</title>\
         <meta http-equiv=refresh content=\"0;url={url}\">\
         <p>Opening <a href=\"{url}\">the debugger</a>…</p>"
    );
    std::fs::create_dir_all(&dir).ok()?;
    write_private(&path, &html).ok()?;
    path.canonicalize().ok()
}

#[cfg(unix)]
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let _ = std::fs::remove_file(path);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(text.as_bytes())
}

#[cfg(not(unix))]
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    // Files under %LOCALAPPDATA% are readable only by their owner.
    std::fs::write(path, text)
}

/// A `file:` URL for an absolute path.
fn file_url(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.trim_start_matches("//?/");
    let mut url = String::from("file://");
    if !text.starts_with('/') {
        url.push('/');
    }
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' | b':' => {
                url.push(b as char)
            }
            _ => url.push_str(&format!("%{b:02X}")),
        }
    }
    url
}

/// A Chromium-based browser that supports `--app`: `$DSEG_APP_BROWSER`, or the first of
/// Chrome, Edge, Chromium and Brave found in their usual places.
fn find_browser() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DSEG_APP_BROWSER").filter(|p| !p.is_empty()) {
        return Some(path.into());
    }
    if cfg!(windows) {
        let roots = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .collect::<Vec<_>>();
        let apps = [
            r"Google\Chrome\Application\chrome.exe",
            r"Microsoft\Edge\Application\msedge.exe",
            r"Chromium\Application\chrome.exe",
            r"BraveSoftware\Brave-Browser\Application\brave.exe",
        ];
        return apps
            .iter()
            .flat_map(|app| roots.iter().map(move |root| root.join(app)))
            .find(|p| p.is_file());
    }
    if cfg!(target_os = "macos") {
        return [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file());
    }
    let names = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "microsoft-edge",
        "microsoft-edge-stable",
        "brave-browser",
    ];
    let path = std::env::var_os("PATH")?;
    names
        .iter()
        .flat_map(|name| std::env::split_paths(&path).map(move |dir| dir.join(name)))
        .find(|p| p.is_file())
}

/// The per-user folder for the app window's browser profile.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_escape_what_urls_cannot_hold() {
        assert_eq!(
            file_url(std::path::Path::new("/home/a b/x#y.html")),
            "file:///home/a%20b/x%23y.html"
        );
        assert_eq!(
            file_url(std::path::Path::new(r"C:\Users\me\open.html")),
            "file:///C:/Users/me/open.html"
        );
    }
}
