//! `dseg gdb`: a GDB server on TCP, through the debug server, so that GDB and the IDEs that
//! drive it share the target with every other client.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Args, ValueEnum};
use dseg_api::methods::session::{ConnectMode, SessionLoadImage, SessionOpen, SessionStatus};
use dseg_api::{Api, ApiExt, ClientInfo, ClientKind, ProbeHandle, SessionHandle};

use crate::server::{Connect, Kind, connect, identify, interactive, runtime, stop_signal};

/// How `dseg gdb` connects when it opens the session.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ConnectArg {
    /// Leave the core running; GDB halts it when it connects.
    Attach,
    /// Halt the core where it is.
    Halt,
    /// Reset the target and halt at the reset vector.
    ResetHalt,
}

#[derive(Debug, Args)]
pub struct GdbArgs {
    /// TCP port GDB connects to, as in `target extended-remote :3333`.
    #[arg(long, default_value_t = 3333)]
    port: u16,
    /// Address to listen on. The default takes connections from this computer only:
    /// anyone who can reach the port controls the target.
    #[arg(long, default_value = "127.0.0.1")]
    address: IpAddr,
    /// Serve this open session, such as "ses:1", instead of opening one.
    #[arg(long, conflicts_with_all = ["probe", "chip", "pack", "connect"])]
    session: Option<String>,
    /// The probe to open a session on, such as "probe:stlink-004A00213433", from
    /// `dseg call probe.list`. May be left out with one probe plugged in.
    #[arg(long)]
    probe: Option<String>,
    /// Chip name, instead of detecting it. Chips outside the built-in families are
    /// looked up in CMSIS-Packs: the one given with --pack, then those installed in the
    /// CMSIS pack root. `dseg call chip.search '{"query": "STM32L476"}'` finds names.
    #[arg(long)]
    chip: Option<String>,
    /// A CMSIS-Pack describing the chip: a .pack file, an unpacked pack, a .pdsc file, or
    /// a directory of packs.
    #[arg(long)]
    pack: Option<PathBuf>,
    /// The firmware's ELF file. GDB reads its own copy; this one gives the debug server
    /// the symbols it uses to explain faults and name functions to other clients.
    #[arg(long)]
    image: Option<PathBuf>,
    /// How to connect when opening the session. A session that is already open is used
    /// as it is.
    #[arg(long, value_enum, default_value = "attach")]
    connect: ConnectArg,
    /// SWD clock in kHz when opening the session.
    #[arg(long)]
    speed_khz: Option<u32>,
    /// Who GDB's calls are attributed to. Defaults to "person" at an interactive
    /// terminal, which can take control from an agent, and "app" otherwise; "person" is
    /// only accepted at an interactive terminal.
    #[arg(long = "as")]
    kind: Option<Kind>,
    /// The name the journal and other clients see for GDB.
    #[arg(long, default_value = "gdb")]
    name: String,
    #[command(flatten)]
    daemon: Connect,
}

pub fn run(args: GdbArgs) -> Result<ExitCode, String> {
    let kind = match args.kind {
        Some(Kind::Person) if !interactive() => {
            return Err("`--as person` needs an interactive terminal".into());
        }
        Some(Kind::Person) => ClientKind::Person,
        Some(Kind::Agent) => ClientKind::Agent,
        Some(Kind::App) => ClientKind::App,
        None if interactive() => ClientKind::Person,
        None => ClientKind::App,
    };
    runtime()?.block_on(async move {
        let client = connect(&args.daemon).await?;
        identify(&client, kind, &args.name).await?;
        let api: Arc<dyn Api> = Arc::new(client);
        let me = Arc::new(ClientInfo::new(
            dseg_api::rpc::next_client_id(),
            args.name.clone(),
            kind,
        ));
        // The debug server opens these files, maybe from another working directory.
        let absolute = |p: &PathBuf| {
            std::path::absolute(p)
                .unwrap_or_else(|_| p.clone())
                .to_string_lossy()
                .into_owned()
        };
        let image = args.image.as_ref().map(absolute);
        let pack = args.pack.as_ref().map(absolute);
        let session = match &args.session {
            Some(text) => {
                let handle: SessionHandle = text
                    .parse()
                    .map_err(|e| format!("--session {text}: {e}"))?;
                let status = api
                    .invoke(
                        me.clone(),
                        SessionStatus {
                            session: Some(handle),
                        },
                    )
                    .await
                    .map_err(|e| e.message)?;
                eprintln!("dseg gdb: {}", status.summary);
                if let Some(path) = image {
                    let loaded = api
                        .invoke(
                            me.clone(),
                            SessionLoadImage {
                                session: Some(handle),
                                path,
                            },
                        )
                        .await
                        .map_err(|e| e.message)?;
                    eprintln!("dseg gdb: {}", loaded.summary);
                }
                handle
            }
            None => {
                let probe = match &args.probe {
                    Some(text) => Some(
                        text.parse::<ProbeHandle>()
                            .map_err(|e| format!("--probe {text}: {e}"))?,
                    ),
                    None => None,
                };
                let opened = api
                    .invoke(
                        me.clone(),
                        SessionOpen {
                            probe,
                            chip: args.chip.clone(),
                            pack,
                            image,
                            connect: match args.connect {
                                ConnectArg::Attach => ConnectMode::Attach,
                                ConnectArg::Halt => ConnectMode::Halt,
                                ConnectArg::ResetHalt => ConnectMode::ResetHalt,
                            },
                            speed_khz: args.speed_khz,
                            catch_faults: None,
                        },
                    )
                    .await
                    .map_err(|e| {
                        let mut text = e.message;
                        if let Some(hint) = e.hint {
                            text.push_str(&format!("\nhint: {hint}"));
                        }
                        text
                    })?;
                eprintln!("dseg gdb: {}", opened.summary);
                opened.data.session
            }
        };
        let gdb = dseg_gdb::GdbServer::new(api, me, session)
            .await
            .map_err(|e| e.message)?;
        gdb.on_log(|line| eprintln!("dseg gdb: {line}"));
        let listener = tokio::net::TcpListener::bind((args.address, args.port))
            .await
            .map_err(|e| format!("cannot listen on {}:{}: {e}", args.address, args.port))?;
        let local = listener
            .local_addr()
            .map_err(|e| format!("cannot read the listening address: {e}"))?;
        // `localhost` names ::1 before 127.0.0.1 on Windows and many other systems, and
        // GDB tries the addresses in turn: told `localhost:3333`, it would wait for ::1 to
        // refuse (about two seconds on Windows) on every connection. Listening on both
        // loopback addresses spares that wait. Best effort: without IPv6, 127.0.0.1 serves.
        let loopback6 = if args.address == IpAddr::V4(Ipv4Addr::LOCALHOST) {
            tokio::net::TcpListener::bind((Ipv6Addr::LOCALHOST, local.port()))
                .await
                .ok()
        } else {
            None
        };
        let also = if loopback6.is_some() {
            format!(" and [::1]:{}", local.port())
        } else {
            String::new()
        };
        eprintln!(
            "dseg gdb: serving {} of {session} on {local}{also}, as {} ({kind}).",
            gdb.describe(),
            args.name
        );
        eprintln!(
            "dseg gdb: connect with  arm-none-eabi-gdb firmware.elf -ex \"target extended-remote {local}\""
        );
        let serve6 = async {
            match loopback6 {
                Some(listener) => gdb.serve(listener).await,
                None => std::future::pending().await,
            }
        };
        let served = tokio::select! {
            r = gdb.serve(listener) => r.map_err(|e| format!("GDB server: {e}")),
            r = serve6 => r.map_err(|e| format!("GDB server on [::1]: {e}")),
            () = stop_signal() => Ok(()),
        };
        gdb.shutdown().await;
        served.map(|()| ExitCode::SUCCESS)
    })
}
