//! The GDB server end to end: a GDB remote protocol client, written out here packet by
//! packet, talks to the server in process, which debugs a simulated STM32F407 running the
//! demo firmware through the debug server. Other clients of the same debug server (an
//! agent, a person) act on the target at the same time, as they would beside an IDE.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dseg_api::{Api, ApiResult, Call, ClientInfo, ClientKind, ErrorKind, SessionHandle};
use dseg_engine::sim::riscv::{SimDebugModule, SimHart};
use dseg_engine::{Engine, EngineConfig};
use dseg_gdb::GdbServer;
use dseg_server::sim::{Demo, Scenario};
use dseg_server::{Server, ServerConfig};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

/// How long any one reply may take before a test fails instead of hanging.
const REPLY_WAIT: Duration = Duration::from_secs(20);

fn gdb_client() -> Arc<ClientInfo> {
    Arc::new(ClientInfo::new(100, "gdb", ClientKind::App))
}

fn agent() -> Arc<ClientInfo> {
    Arc::new(ClientInfo::new(1, "test-agent", ClientKind::Agent))
}

fn person() -> Arc<ClientInfo> {
    Arc::new(ClientInfo::new(2, "jeff", ClientKind::Person))
}

async fn call(
    server: &Server,
    who: &Arc<ClientInfo>,
    method: &str,
    params: Value,
) -> ApiResult<Value> {
    server.call(Call::json(who.clone(), method, params)?).await
}

/// The demo STM32F407 with its firmware, a debug server, a session opened by the GDB
/// server's client, and the GDB server, connected to a [`Gdb`].
struct Bench {
    demo: Demo,
    server: Arc<Server>,
    gdb: Gdb,
    served: tokio::task::JoinHandle<std::io::Result<()>>,
    log: Log,
    _dir: TempDir,
}

/// A directory removed when the test ends.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Bench {
    async fn start(name: &str) -> Bench {
        let dir = std::env::temp_dir().join(format!("dseg-gdb-{name}-{}", std::process::id()));
        let engine = Engine::new(EngineConfig {
            usb: false,
            ..Default::default()
        });
        let demo = Demo::stm32f4(engine, Scenario::Steady, &dir).unwrap();
        let elf = demo.image.clone().unwrap();
        let server = Arc::new(Server::new(
            demo.engine.clone(),
            ServerConfig {
                images: vec![(demo.simulator.id.clone(), elf)],
                ..Default::default()
            },
        ));
        let me = gdb_client();
        let opened = call(&server, &me, "session.open", json!({})).await.unwrap();
        let session: SessionHandle = serde_json::from_value(opened["session"].clone()).unwrap();
        let api: Arc<dyn Api> = server.clone();
        let gdb_server = GdbServer::new(api, me, session).await.unwrap();
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let lines = log.clone();
        gdb_server.on_log(move |line| lines.lock().unwrap().push(line.to_owned()));
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let served = tokio::spawn(async move { gdb_server.serve_connection(theirs).await });
        let mut gdb = Gdb {
            stream: ours,
            buffer: Vec::new(),
            acks: true,
            console: String::new(),
        };
        let supported = gdb
            .request("qSupported:multiprocess+;swbreak+;hwbreak+;vContSupported+")
            .await;
        assert!(supported.contains("PacketSize="), "{supported}");
        assert!(supported.contains("qXfer:features:read+"), "{supported}");
        assert!(supported.contains("qXfer:memory-map:read+"), "{supported}");
        assert!(supported.contains("QStartNoAckMode+"), "{supported}");
        assert_eq!(gdb.request("QStartNoAckMode").await, "OK");
        gdb.acks = false;
        assert_eq!(gdb.request("!").await, "OK");
        Bench {
            demo,
            server,
            gdb,
            served,
            log,
            _dir: TempDir(dir),
        }
    }
}

/// Everything the GDB server has logged so far.
fn logged(log: &Log) -> String {
    log.lock().unwrap().join("\n")
}

type Log = Arc<std::sync::Mutex<Vec<String>>>;

/// The core's run state, as the debug server reports it.
async fn run_state(server: &Server) -> String {
    let status = call(server, &agent(), "session.status", json!({}))
        .await
        .unwrap();
    status["state"]["run"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// The GDB end of a connection: frames packets, checks acknowledgements, and keeps the
/// console output (`O` packets) the server sends.
struct Gdb {
    stream: DuplexStream,
    buffer: Vec<u8>,
    acks: bool,
    console: String,
}

impl Gdb {
    async fn send_raw(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).await.unwrap();
    }

    async fn send(&mut self, payload: &[u8]) {
        let sum = payload.iter().fold(0u8, |s, b| s.wrapping_add(*b));
        let mut packet = vec![b'$'];
        packet.extend_from_slice(payload);
        packet.extend_from_slice(format!("#{sum:02x}").as_bytes());
        self.send_raw(&packet).await;
        if self.acks {
            let ack = self.byte().await;
            assert_eq!(
                ack,
                b'+',
                "the server did not acknowledge {:?}",
                String::from_utf8_lossy(payload)
            );
        }
    }

    async fn byte(&mut self) -> u8 {
        if self.buffer.is_empty() {
            let mut chunk = [0u8; 4096];
            let n = tokio::time::timeout(REPLY_WAIT, self.stream.read(&mut chunk))
                .await
                .expect("the server did not answer in time")
                .unwrap();
            assert!(n > 0, "the server closed the connection");
            self.buffer.extend_from_slice(&chunk[..n]);
        }
        self.buffer.remove(0)
    }

    /// The next packet's payload, with its checksum checked and acknowledged.
    async fn packet(&mut self) -> Vec<u8> {
        while self.byte().await != b'$' {}
        let mut payload = Vec::new();
        loop {
            match self.byte().await {
                b'#' => break,
                b => payload.push(b),
            }
        }
        let checksum = [self.byte().await, self.byte().await];
        let sum = payload.iter().fold(0u8, |s, b| s.wrapping_add(*b));
        assert_eq!(
            std::str::from_utf8(&checksum).unwrap(),
            format!("{sum:02x}"),
            "bad checksum on {:?}",
            String::from_utf8_lossy(&payload)
        );
        if self.acks {
            self.send_raw(b"+").await;
        }
        unescape(&payload)
    }

    /// The next reply that is not console output; console output is kept in `console`.
    async fn reply(&mut self) -> String {
        loop {
            let p = self.packet().await;
            if p.len() > 1 && p[0] == b'O' && p != b"OK" {
                let text = unhex(&String::from_utf8_lossy(&p[1..]));
                self.console.push_str(&String::from_utf8_lossy(&text));
                continue;
            }
            return String::from_utf8_lossy(&p).into_owned();
        }
    }

    async fn request(&mut self, payload: &str) -> String {
        self.send(payload.as_bytes()).await;
        self.reply().await
    }

    /// A `monitor` command's console output.
    async fn monitor(&mut self, command: &str) -> String {
        self.console.clear();
        let reply = self
            .request(&format!("qRcmd,{}", hex(command.as_bytes())))
            .await;
        assert_eq!(reply, "OK", "monitor {command}: {}", self.console);
        std::mem::take(&mut self.console)
    }

    /// Reads `length` bytes of memory.
    async fn read(&mut self, address: u32, length: u32) -> Vec<u8> {
        let reply = self.request(&format!("m{address:x},{length:x}")).await;
        assert!(!reply.starts_with('E'), "m{address:x}: {reply}");
        unhex(&reply)
    }

    /// Register `n`, as a little-endian number.
    async fn register(&mut self, n: usize) -> u64 {
        let reply = self.request(&format!("p{n:x}")).await;
        let bytes = unhex(&reply);
        assert!(!bytes.is_empty(), "p{n:x}: {reply}");
        bytes.iter().rev().fold(0, |v, b| (v << 8) | u64::from(*b))
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .filter_map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok())
        .collect()
}

fn unescape(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len());
    let mut bytes = payload.iter();
    while let Some(&b) = bytes.next() {
        if b == b'}' {
            if let Some(&next) = bytes.next() {
                out.push(next ^ 0x20);
            }
        } else {
            out.push(b);
        }
    }
    out
}

fn escape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for &b in data {
        if matches!(b, b'$' | b'#' | b'}' | b'*') {
            out.extend_from_slice(&[b'}', b ^ 0x20]);
        } else {
            out.push(b);
        }
    }
    out
}

/// The hardware breakpoints the debug server has set, as addresses.
async fn breakpoints(server: &Server) -> Vec<u64> {
    let list = call(server, &agent(), "breakpoint.list", json!({}))
        .await
        .unwrap();
    list["breakpoints"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["location"]["address"].as_str())
        .map(|a| u64::from_str_radix(a.trim_start_matches("0x"), 16).unwrap())
        .collect()
}

/// The data watchpoints the debug server has set.
async fn watchpoints(server: &Server) -> Vec<Value> {
    let list = call(server, &agent(), "watchpoint.list", json!({}))
        .await
        .unwrap();
    list["watchpoints"].as_array().unwrap().clone()
}

/// The PC register's number in the target description, and the number of registers in
/// a `g` reply: a Cortex-M4F has r0-r12, sp, lr, pc, xpsr, msp, psp, primask, basepri,
/// faultmask and control there.
const PC: usize = 15;
const G_REGISTERS: usize = 23;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gdb_reads_writes_steps_and_breaks_on_the_simulated_stm32f4() {
    let Bench {
        server,
        mut gdb,
        served,
        log,
        ..
    } = Bench::start("basics").await;

    // The target description and memory map GDB asks for after qSupported.
    let xml = gdb.request("qXfer:features:read:target.xml:0,3fff").await;
    assert!(xml.starts_with('l'), "{xml}");
    assert!(xml.contains("org.gnu.gdb.arm.m-profile"), "{xml}");
    assert!(xml.contains("org.gnu.gdb.arm.vfp"), "{xml}");
    let map = gdb.request("qXfer:memory-map:read::0,3fff").await;
    assert!(
        map.contains(r#"<memory type="flash" start="0x8000000""#),
        "{map}"
    );
    assert!(map.contains(r#"<property name="blocksize">"#), "{map}");
    // GDB may read a document in pieces.
    let first = gdb.request("qXfer:features:read:target.xml:0,10").await;
    assert!(first.starts_with('m') && first.len() == 17, "{first}");

    // Attaching halts the running core.
    assert_eq!(gdb.request("qAttached").await, "1");
    let stop = gdb.request("?").await;
    assert!(stop.starts_with("T05"), "{stop}");
    assert!(stop.contains("thread:1;"), "{stop}");
    assert_eq!(run_state(&server).await, "halted");

    // Registers: `g` holds the core registers, `p` and `P` any of them, the FPU's too.
    let g = gdb.request("g").await;
    assert_eq!(g.len(), G_REGISTERS * 8, "{g}");
    let pc = gdb.register(PC).await;
    assert_eq!(
        format!("{:08x}", (pc as u32).swap_bytes()),
        g[PC * 8..PC * 8 + 8]
    );
    assert!((0x0800_0000..0x0810_0000).contains(&pc), "pc {pc:#x}");
    let d1 = G_REGISTERS + 1;
    assert_eq!(
        gdb.request(&format!("P{d1:x}=000000000000f83f")).await,
        "OK"
    );
    assert_eq!(gdb.request(&format!("p{d1:x}")).await, "000000000000f83f");

    // Memory: hex writes (M), binary writes (X) with escaped bytes, and reads.
    assert_eq!(gdb.request("M20001000,4:78563412").await, "OK");
    assert_eq!(gdb.read(0x2000_1000, 4).await, [0x78, 0x56, 0x34, 0x12]);
    let data = [b'$', b'#', b'}', b'*', 0, 0xff];
    let mut x = b"X20001004,6:".to_vec();
    x.extend_from_slice(&escape(&data));
    gdb.send(&x).await;
    assert_eq!(gdb.reply().await, "OK");
    assert_eq!(gdb.read(0x2000_1004, 6).await, data);
    let cpuid = gdb.read(0xE000_ED00, 4).await;
    let cpuid = u32::from_le_bytes(cpuid.try_into().unwrap());
    assert_eq!((cpuid >> 4) & 0xfff, 0xc24, "CPUID {cpuid:#x}");
    // A read larger than one API call comes back whole.
    assert_eq!(gdb.read(0x0800_0000, 0x600).await.len(), 0x600);

    // An instruction step moves the PC and stops with SIGTRAP.
    let stop = gdb.request("vCont;s:1").await;
    assert!(stop.starts_with("T05"), "{stop}");
    assert_ne!(gdb.register(PC).await, pc);

    // Breakpoints go to the hardware comparators. GDB takes them out and puts them back
    // at every stop; the target's comparators change only when the core next runs.
    let at = 0x0800_0300u64;
    assert_eq!(gdb.request(&format!("Z1,{at:x},2")).await, "OK");
    assert_eq!(breakpoints(&server).await, [at]);
    assert_eq!(gdb.request(&format!("z1,{at:x},2")).await, "OK");
    assert_eq!(breakpoints(&server).await, [at]);
    assert_eq!(gdb.request(&format!("Z1,{at:x},2")).await, "OK");
    assert_eq!(gdb.request(&format!("z1,{at:x},2")).await, "OK");
    // Software breakpoints in flash are hardware ones too.
    assert_eq!(gdb.request("Z0,8000310,2").await, "OK");
    assert_eq!(breakpoints(&server).await, [at, 0x0800_0310]);

    // Watchpoints use the data watchpoint comparators.
    assert_eq!(gdb.request("Z2,20000040,4").await, "OK");
    assert_eq!(gdb.request("Z3,20000080,4").await, "OK");
    let watched = watchpoints(&server).await;
    assert_eq!(watched.len(), 2, "{watched:?}");
    assert_eq!(watched[0]["access"], "write", "{watched:?}");
    assert_eq!(watched[1]["access"], "read", "{watched:?}");
    assert_eq!(gdb.request("z3,20000080,4").await, "OK");

    // Continue, then Ctrl-C: the stop is SIGINT, and the points GDB removed before
    // continuing are gone from the target.
    gdb.send(b"vCont;c").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(run_state(&server).await, "running");
    gdb.send_raw(&[0x03]).await;
    let stop = gdb.reply().await;
    assert!(stop.starts_with("T02"), "{stop}");
    assert_eq!(breakpoints(&server).await, [0x0800_0310]);
    assert_eq!(watchpoints(&server).await.len(), 1);

    // Monitor commands print on GDB's console; a bad one prints an error.
    let help = gdb.monitor("help").await;
    assert!(help.contains("reset") && help.contains("call"), "{help}");
    let bad = gdb.monitor("bogus").await;
    assert!(bad.starts_with("error:"), "{bad}");
    let read = gdb
        .monitor(r#"call mem.read {"address": "0x20001000", "length": 4}"#)
        .await;
    assert!(read.contains("78 56 34 12"), "{read}");
    let status = gdb.monitor("status").await;
    assert!(status.contains("ses:1"), "{status}");

    // Detaching takes GDB's points off the target, lets the core run and gives up
    // control.
    assert_eq!(gdb.request("D").await, "OK");
    assert!(breakpoints(&server).await.is_empty());
    assert!(watchpoints(&server).await.is_empty());
    assert_eq!(run_state(&server).await, "running");
    let lease = call(&server, &agent(), "lease.status", json!({}))
        .await
        .unwrap();
    assert!(lease["holder"].is_null(), "{lease}");
    assert!(logged(&log).contains("GDB detached"), "{}", logged(&log));
    drop(gdb);
    served.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gdb_sees_a_fault_with_the_diagnosis_and_loads_flash() {
    let Bench {
        demo,
        server,
        mut gdb,
        served,
        log,
        ..
    } = Bench::start("fault").await;
    assert!(gdb.request("?").await.starts_with("T05"));

    // A fault while GDB waits: SIGSEGV, with the debug server's diagnosis on the console.
    gdb.send(b"vCont;c").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    demo.fault_now();
    let stop = gdb.reply().await;
    assert!(stop.starts_with("T0b"), "{stop} {}", gdb.console);
    let note = std::mem::take(&mut gdb.console);
    assert!(note.contains("UsageFault"), "{note}");
    assert!(note.contains("`monitor fault`"), "{note}");
    let fault = gdb.monitor("fault").await;
    assert!(fault.contains("DIVBYZERO"), "{fault}");

    // `load`: GDB erases and writes flash with vFlash packets; the server programs the
    // image with flash.program when GDB says it is done, and resets the core halted.
    // A first load leaves data past where the second one ends.
    let earlier = vec![0x5Au8; 512];
    assert_eq!(gdb.request("vFlashErase:080e0000,00020000").await, "OK");
    let mut write = b"vFlashWrite:80e0000:".to_vec();
    write.extend_from_slice(&escape(&earlier));
    gdb.send(&write).await;
    assert_eq!(gdb.reply().await, "OK");
    assert_eq!(gdb.request("vFlashDone").await, "OK");
    assert_eq!(gdb.read(0x080e_0000, 512).await, earlier);

    let image: Vec<u8> = (0..256u32).map(|i| (i * 7 + 3) as u8).collect();
    assert_eq!(gdb.request("vFlashErase:080e0000,00020000").await, "OK");
    let mut write = b"vFlashWrite:80e0000:".to_vec();
    write.extend_from_slice(&escape(&image));
    gdb.send(&write).await;
    assert_eq!(gdb.reply().await, "OK");
    assert_eq!(gdb.request("vFlashDone").await, "OK");
    assert_eq!(gdb.read(0x080e_0000, 256).await, image);
    // What GDB erased and did not write reads as erased.
    assert_eq!(gdb.read(0x080e_0100, 256).await, [0xFF; 256]);
    assert!(
        logged(&log).contains("GDB loaded 256 bytes"),
        "{}",
        logged(&log)
    );
    assert_eq!(run_state(&server).await, "halted");

    // `run` resets the target and stops at the reset vector; `kill` leaves it halted.
    let stop = gdb.request(&format!("vRun;{}", hex(b"firmware.elf"))).await;
    assert!(stop.starts_with("T05"), "{stop}");
    assert_eq!(gdb.request("vKill;1").await, "OK");
    assert_eq!(run_state(&server).await, "halted");
    let lease = call(&server, &agent(), "lease.status", json!({}))
        .await
        .unwrap();
    assert!(lease["holder"].is_null(), "{lease}");
    // GDB leaving after a kill does not set the core running again.
    drop(gdb);
    served.await.unwrap().unwrap();
    assert_eq!(run_state(&server).await, "halted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gdb_shares_the_target_with_agents_and_people() {
    let Bench {
        server,
        mut gdb,
        served,
        log,
        ..
    } = Bench::start("sharing").await;
    assert!(gdb.request("?").await.starts_with("T05"));
    assert_eq!(gdb.request("Z1,8000300,2").await, "OK");

    // While GDB's continue waits, an agent cannot halt the core: GDB holds control.
    gdb.send(b"vCont;c").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let refused = call(&server, &agent(), "core.halt", json!({}))
        .await
        .unwrap_err();
    assert_eq!(refused.kind, ErrorKind::LeaseHeld, "{refused:?}");
    // It can still read.
    call(
        &server,
        &agent(),
        "var.inspect",
        json!({"expression": "g_ticks"}),
    )
    .await
    .unwrap();

    // A person can take control at any time. GDB says so, and its continue ends when the
    // person halts the core.
    let person = person();
    call(&server, &person, "core.halt", json!({}))
        .await
        .unwrap();
    let stop = gdb.reply().await;
    assert!(stop.starts_with("T02"), "{stop}");
    let note = std::mem::take(&mut gdb.console);
    assert!(note.contains("jeff"), "{note}");

    // While the person holds control, GDB can read but not write.
    assert_eq!(gdb.read(0x2000_1000, 4).await.len(), 4);
    let refused = gdb.request("M20001000,4:00000000").await;
    assert!(refused.starts_with('E'), "{refused}");
    assert!(
        logged(&log).contains("controlled by jeff"),
        "{}",
        logged(&log)
    );

    // Once the person lets go, GDB carries on, and its breakpoint is still on the target.
    call(&server, &person, "lease.release", json!({}))
        .await
        .unwrap();
    assert_eq!(gdb.request("M20001000,4:00000000").await, "OK");
    assert_eq!(breakpoints(&server).await, [0x0800_0300]);

    // When GDB goes away without detaching, as an IDE's Stop button does, its breakpoints
    // come off, the halted core runs as after a detach, and control is released.
    assert_eq!(run_state(&server).await, "halted");
    drop(gdb);
    served.await.unwrap().unwrap();
    assert!(breakpoints(&server).await.is_empty());
    assert_eq!(run_state(&server).await, "running");
    assert!(
        logged(&log).contains("GDB left without detaching; the core runs"),
        "{}",
        logged(&log)
    );
    let lease = call(&server, &agent(), "lease.status", json!({}))
        .await
        .unwrap();
    assert!(lease["holder"].is_null(), "{lease}");
}

/// On an STM32N6 a reset would close debug access until the board is power-cycled, and
/// programs run from RAM. GDB's `load` writes the program with `X` packets, and `run` and
/// `monitor reset` start it again from its vector table without a reset.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gdb_loads_into_ram_and_restarts_without_a_reset_on_the_stm32n6() {
    use dseg_engine::sim::{SimChip, SimTarget};

    let engine = Engine::new(EngineConfig {
        usb: false,
        ..Default::default()
    });
    let sim = engine.add_simulator(SimTarget::with_chip(SimChip::Stm32N6));
    let server = Arc::new(Server::new(engine.clone(), ServerConfig::default()));
    let me = gdb_client();
    let opened = call(&server, &me, "session.open", json!({})).await.unwrap();
    assert_eq!(opened["chip"]["name"], "STM32N6", "{opened}");
    let session: SessionHandle = serde_json::from_value(opened["session"].clone()).unwrap();
    let api: Arc<dyn Api> = server.clone();
    let gdb_server = GdbServer::new(api, me, session).await.unwrap();
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    let _served = tokio::spawn(async move { gdb_server.serve_connection(theirs).await });
    let mut gdb = Gdb {
        stream: ours,
        buffer: Vec::new(),
        acks: false,
        console: String::new(),
    };
    assert!(gdb.request("?").await.starts_with("T05"));

    // Before anything is loaded there is nothing to start, and the chip is not reset.
    let said = gdb.monitor("reset halt").await;
    assert!(said.contains("Load a program into RAM"), "{said}");

    // `load` of a program in two sections: data in DTCM, whose first words could pass for
    // a vector table (a RAM address, then an odd RAM address), then the real vector table
    // and code in AXISRAM2. GDB then points PC at the entry, which picks the real table.
    let mut data = [0x11u8; 128];
    data[..4].copy_from_slice(&0x3000_1000u32.to_le_bytes());
    data[4..8].copy_from_slice(&0x3000_0041u32.to_le_bytes());
    let mut write = b"X30000000,80:".to_vec();
    write.extend_from_slice(&escape(&data));
    gdb.send(&write).await;
    assert_eq!(gdb.reply().await, "OK");
    let mut program = Vec::new();
    program.extend_from_slice(&0x341F_FD00u32.to_le_bytes());
    program.extend_from_slice(&0x3418_0441u32.to_le_bytes());
    program.resize(0x40, 0);
    program.extend_from_slice(&[0xFE, 0xE7]); // b .
    program.resize(0x80, 0);
    let mut write = format!("X34180400,{:x}:", program.len()).into_bytes();
    write.extend_from_slice(&escape(&program));
    gdb.send(&write).await;
    assert_eq!(gdb.reply().await, "OK");
    assert_eq!(gdb.request("Pf=40041834").await, "OK");
    // A PC set by hand afterwards does not hide the entry point `load` wrote.
    assert_eq!(gdb.request("Pf=00000030").await, "OK");

    // `run`: the program starts again from its table, halted at its entry.
    let stop = gdb.request(&format!("vRun;{}", hex(b"firmware.elf"))).await;
    assert!(stop.starts_with("T05"), "{stop}");
    assert_eq!(gdb.register(PC).await, 0x3418_0440);
    {
        let sim = sim.sim.lock();
        assert_eq!(sim.resets, 0, "the chip was reset");
        assert!(!sim.debug_closed);
        assert_eq!(sim.peek(0xE000_ED08), 0x3418_0400, "VTOR");
        assert_eq!(sim.core_register(17), 0x341F_FD00, "MSP");
    }

    // `monitor reset` does the same and says so; `monitor reset hold` is refused.
    let said = gdb.monitor("reset halt").await;
    assert!(said.contains("without a reset"), "{said}");
    assert!(said.contains("0x34180400"), "{said}");
    let said = gdb.monitor("reset hold").await;
    assert!(said.contains("error"), "{said}");
    assert!(said.contains("power-cycled"), "{said}");
    let said = gdb.monitor("reset run").await;
    assert!(said.contains("it runs"), "{said}");
    let sim = sim.sim.lock();
    assert_eq!(sim.resets, 0);
    assert!(!sim.reset_asserted());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gdb_debugs_a_simulated_riscv_hart() {
    let engine = Engine::new(EngineConfig {
        usb: false,
        ..Default::default()
    });
    let sim = engine.add_riscv_simulator(SimDebugModule::new(vec![SimHart::rv32()]));
    let server = Arc::new(Server::new(engine, ServerConfig::default()));
    let me = gdb_client();
    let opened = call(&server, &me, "session.open", json!({})).await.unwrap();
    let session: SessionHandle = serde_json::from_value(opened["session"].clone()).unwrap();
    let api: Arc<dyn Api> = server.clone();
    let gdb_server = GdbServer::new(api, me, session).await.unwrap();
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    let served = tokio::spawn(async move { gdb_server.serve_connection(theirs).await });
    let mut gdb = Gdb {
        stream: ours,
        buffer: Vec::new(),
        acks: true,
        console: String::new(),
    };
    let supported = gdb.request("qSupported:swbreak+;hwbreak+").await;
    assert!(supported.contains("qXfer:memory-map:read+"), "{supported}");

    // A RISC-V target description, and a memory map of the simulator's RAM alone: the
    // Cortex-M peripheral and system windows do not apply.
    let xml = gdb.request("qXfer:features:read:target.xml:0,3fff").await;
    assert!(
        xml.contains("<architecture>riscv:rv32</architecture>"),
        "{xml}"
    );
    assert!(xml.contains("org.gnu.gdb.riscv.cpu"), "{xml}");
    let map = gdb.request("qXfer:memory-map:read::0,3fff").await;
    assert!(
        map.contains(r#"<memory type="ram" start="0x80000000" length="0x10000"/>"#),
        "{map}"
    );
    assert_eq!(map.matches("<memory ").count(), 1, "{map}");

    // Attaching halts the hart.
    let stop = gdb.request("?").await;
    assert!(stop.starts_with("T05"), "{stop}");
    assert!(sim.module.lock().unwrap().hart(0).halted());

    // x0 to x31 and pc, 32 bits each.
    const PC: usize = 32;
    let g = gdb.request("g").await;
    assert_eq!(g.len(), 33 * 8, "{g}");
    assert_eq!(gdb.register(PC).await, 0x8000_0000);
    assert_eq!(gdb.request("Pa=78563412").await, "OK");
    assert_eq!(sim.module.lock().unwrap().hart(0).gprs[10], 0x1234_5678);
    assert_eq!(gdb.register(10).await, 0x1234_5678);

    assert_eq!(gdb.request("M80000100,4:efbeadde").await, "OK");
    assert_eq!(gdb.read(0x8000_0100, 4).await, [0xef, 0xbe, 0xad, 0xde]);

    // The simulated hart advances four bytes a step.
    let stop = gdb.request("vCont;s:1").await;
    assert!(stop.starts_with("T05"), "{stop}");
    assert_eq!(gdb.register(PC).await, 0x8000_0004);

    // Breakpoints go to the hart's triggers. Continuing, then hitting one, stops GDB.
    let at = 0x8000_0200u64;
    assert_eq!(gdb.request(&format!("Z0,{at:x},4")).await, "OK");
    gdb.send(b"vCont;c").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(run_state(&server).await, "running");
    assert_eq!(breakpoints(&server).await, [at]);
    sim.module.lock().unwrap().hit(0, at, 2);
    let stop = gdb.reply().await;
    assert!(stop.starts_with("T05"), "{stop}");
    assert_eq!(gdb.register(PC).await, at);
    assert_eq!(gdb.request(&format!("z0,{at:x},4")).await, "OK");

    assert_eq!(gdb.request("D").await, "OK");
    assert!(breakpoints(&server).await.is_empty());
    assert_eq!(run_state(&server).await, "running");
    drop(gdb);
    served.await.unwrap().unwrap();
}
