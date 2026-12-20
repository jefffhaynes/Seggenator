//! `dbg app`: the debugger's graphical app.
//!
//! The command starts the debug server in this process, serves the web app and its API on
//! a loopback port, and opens the app in a window of its own: Chrome, Edge or Chromium in
//! app mode when one is installed, otherwise a tab of the default browser. The app is a
//! client of the public API like any other, so agents and scripts see the same sessions.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::{Args, ValueEnum};
use dbg_engine::{Engine, EngineConfig};
use dbg_server::sim::{Demo, Scenario};
use dbg_server::{Server, ServerConfig};
use dbg_web::{OnDisconnect, WebOptions};

/// The port the app listens on when it is free. The front end's development server
/// (`npm run dev` in `app/`) forwards its API calls here.
const DEFAULT_PORT: u16 = 7878;

const EXAMPLES: &str = "\
Examples:
  dbg app --sim                 try it with a simulated board, no hardware needed
  dbg app                       the probes on this computer
  dbg app --no-open             print the address and open it yourself
  dbg app --sim --no-open --dev-origin http://localhost:5173
                                serve the API to the front end's development server

The window is Chrome, Edge or Chromium in app mode when one is installed (set
DBG_APP_BROWSER to the path of another Chromium-based browser), otherwise a tab of the
default browser. Closing the window stops the app; so does Ctrl+C.";

/// Arguments of `dbg app`.
#[derive(Debug, Args)]
#[command(after_help = EXAMPLES)]
pub struct AppArgs {
    /// Use a simulated board running demo firmware instead of USB probes.
    #[arg(long)]
    sim: bool,
    /// What the simulated board's firmware does.
    #[arg(long, value_enum, default_value_t = ScenarioArg::Demo, requires = "sim")]
    scenario: ScenarioArg,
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
    /// Serve the app from this folder instead of the copy built into dbg.
    #[arg(long, value_name = "DIR")]
    assets_dir: Option<PathBuf>,
    /// Also append the journal of every call to this file, as JSON Lines.
    #[arg(long, value_name = "FILE")]
    journal: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum ScenarioArg {
    /// Telemetry, a shell, then I2C errors from 8 s and a hard fault and reset at 12 s,
    /// repeating.
    Demo,
    /// Telemetry and a shell, nothing going wrong.
    Steady,
}

/// Runs `dbg app` until the window closes or Ctrl+C.
pub fn run(args: AppArgs) -> Result<ExitCode, String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("dbg-app")
        .build()
        .map_err(|e| format!("cannot start: {e}"))?;
    runtime.block_on(serve(args))
}

async fn serve(args: AppArgs) -> Result<ExitCode, String> {
    if args.assets_dir.is_none() && !dbg_web::has_embedded_app() {
        eprintln!(
            "dbg: this build of dbg does not include the app; build it with `npm ci && npm run build` \
             in app/ and rebuild dbg, or pass --assets-dir app/dist"
        );
    }

    // The demo firmware runs while `demo` lives, so it is kept until the end.
    let (engine, demo) = if args.sim {
        let scenario = match args.scenario {
            ScenarioArg::Demo => Scenario::Demo,
            ScenarioArg::Steady => Scenario::Steady,
        };
        let demo = Demo::start(scenario);
        (demo.engine.clone(), Some(demo))
    } else {
        (Engine::new(EngineConfig::default()), None)
    };
    let server = Server::new(
        engine,
        ServerConfig {
            name: format!("dbg app {}", env!("CARGO_PKG_VERSION")),
            journal_path: args.journal.clone(),
            ..ServerConfig::default()
        },
    );

    let gone = server.clone();
    let options = |port: u16| WebOptions {
        addr: SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        extra_origins: args.dev_origin.clone(),
        assets_dir: args.assets_dir.clone(),
        on_disconnect: Some(OnDisconnect(Arc::new({
            let gone = gone.clone();
            move |client| gone.client_gone(client)
        }))),
        ..WebOptions::default()
    };
    let api: Arc<dyn dbg_api::api::Api> = Arc::new(server.clone());
    let web = match args.port {
        Some(port) => dbg_web::serve(api, options(port)).await,
        None => match dbg_web::serve(api.clone(), options(DEFAULT_PORT)).await {
            Ok(web) => Ok(web),
            Err(dbg_web::WebError::Bind { .. }) => dbg_web::serve(api, options(0)).await,
            Err(e) => Err(e),
        },
    }
    .map_err(|e| e.to_string())?;

    let url = web.url();
    eprintln!("dbg app: {url}");
    for origin in &args.dev_origin {
        eprintln!(
            "dbg app: development front end at {}/#token={}",
            origin.trim_end_matches('/'),
            web.token()
        );
    }
    if args.sim {
        eprintln!("dbg app: simulated board running demo firmware");
    }

    let window = if args.no_open {
        None
    } else {
        open(&url, args.in_browser)
    };
    match &window {
        Some(Opened::Window(_)) => eprintln!("dbg app: close the window or press Ctrl+C to stop"),
        _ => eprintln!("dbg app: press Ctrl+C to stop"),
    }

    let closed = async {
        match window {
            Some(Opened::Window(child)) => wait_for_window(child).await,
            _ => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = closed => {}
    }

    eprintln!("dbg app: stopping");
    // Upgraded WebSocket connections can outlive a graceful stop, so it gets a deadline.
    let _ = tokio::time::timeout(Duration::from_secs(2), web.shutdown()).await;
    server.shutdown().await;
    drop(demo);
    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------------------
// The window

/// How the app was opened.
enum Opened {
    /// A browser process of our own, in app mode, whose exit means the window closed.
    Window(std::process::Child),
    /// A tab in the default browser, which we cannot follow.
    Tab,
}

/// Opens the app in an app-mode window, or else in the default browser. Failure is not
/// fatal: the address is printed either way.
fn open(url: &str, in_browser: bool) -> Option<Opened> {
    let target = launch_page(url);
    if !in_browser && let Some(browser) = find_browser() {
        let profile = state_dir().join("app-window");
        let _ = std::fs::create_dir_all(&profile);
        let mut command = std::process::Command::new(&browser);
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
            Ok(child) => return Some(Opened::Window(child)),
            Err(e) => eprintln!("dbg app: cannot start {}: {e}", browser.display()),
        }
    }
    let status = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", &target])
            .status()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(&target).status()
    } else {
        std::process::Command::new("xdg-open").arg(&target).status()
    };
    match status {
        Ok(s) if s.success() => Some(Opened::Tab),
        _ => {
            eprintln!("dbg app: cannot open a browser; open the address above");
            None
        }
    }
}

/// Waits until the app window's browser process exits. A browser that hands the window to
/// an instance already running on the same profile exits at once; then the window cannot
/// be followed and only Ctrl+C stops the app.
async fn wait_for_window(mut child: std::process::Child) {
    let started = Instant::now();
    let exited = tokio::task::spawn_blocking(move || child.wait()).await;
    if matches!(exited, Ok(Ok(_))) && started.elapsed() > Duration::from_secs(3) {
        return;
    }
    std::future::pending::<()>().await;
}

/// What to hand the browser: a file only this user can read that forwards to the app, so
/// the token does not appear in the process list where other users can see it. Falls back
/// to the address itself.
fn launch_page(url: &str) -> String {
    let dir = state_dir();
    let path = dir.join("app-open.html");
    let html = format!(
        "<!doctype html><meta charset=utf-8><title>Opening dbg</title>\
         <meta http-equiv=refresh content=\"0;url={url}\">\
         <p>Opening <a href=\"{url}\">the debugger</a>…</p>"
    );
    if std::fs::create_dir_all(&dir).is_err() || write_private(&path, &html).is_err() {
        return url.to_owned();
    }
    match path.canonicalize() {
        Ok(p) => file_url(&p),
        Err(_) => url.to_owned(),
    }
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

/// A Chromium-based browser that supports `--app`: `$DBG_APP_BROWSER`, or the first of
/// Chrome, Edge, Chromium and Brave found in their usual places.
fn find_browser() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DBG_APP_BROWSER").filter(|p| !p.is_empty()) {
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
            return local.join("dbg");
        }
    } else if cfg!(target_os = "macos") {
        if let Some(home) = var("HOME") {
            return home.join("Library/Application Support/dbg");
        }
    } else if let Some(state) = var("XDG_STATE_HOME") {
        return state.join("dbg");
    } else if let Some(home) = var("HOME") {
        return home.join(".local/state/dbg");
    }
    std::env::temp_dir().join("dbg")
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
