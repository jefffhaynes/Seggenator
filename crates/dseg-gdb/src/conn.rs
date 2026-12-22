//! One GDB connection: the packets GDB sends, answered with calls to the debug API.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use dseg_api::methods::breakpoint::{BreakpointClear, BreakpointList, BreakpointSet};
use dseg_api::methods::core::{
    CoreHalt, CoreRegisters, CoreReset, CoreResume, CoreRunUntil, CoreStep, CoreWriteRegister,
    OnTimeout, ResetMode, RunOutcome, StepMode, StopKind,
};
use dseg_api::methods::events::{EventKind, EventsWait};
use dseg_api::methods::flash::{AfterFlash, FlashErase, FlashProgram};
use dseg_api::methods::job::{JobState, JobWait};
use dseg_api::methods::lease::{LeaseRelease, LeaseStatus};
use dseg_api::methods::mem::{MemFormat, MemRead, MemWrite};
use dseg_api::methods::session::SessionStatus;
use dseg_api::methods::watchpoint::{WatchAccess, WatchpointClear, WatchpointList, WatchpointSet};
use dseg_api::{
    Addr, ApiError, ApiResult, BreakpointHandle, ErrorKind, HaltReason, RegValue, Reply, RunState,
    State,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, WriteHalf};
use tokio::sync::{mpsc, watch};

use crate::Inner;
use crate::packet::{self, Decoder, Incoming, address_length, hex, number, unhex};
use crate::target::Reg;

/// The packet size GDB is told: the longest packet it may send, and so the most memory
/// one `X` or `vFlashWrite` packet carries and twice the most one `m` reply carries.
const PACKET_SIZE: usize = 0x4000;

/// Most bytes one mem.read returns inline.
const READ_CHUNK: u64 = 1024;

/// How long one core.run_until waits before the server asks again. The longest the API
/// allows, so that a target left running adds few calls to the journal.
const RUN_WAIT_MS: u32 = 600_000;

/// How long a disconnecting GDB's run waits to end once control has been released.
const ABANDON_WAIT: Duration = Duration::from_secs(5);

/// The thread GDB sees: the core.
const THREAD: &str = "1";

const SIGINT: u8 = 2;
const SIGTRAP: u8 = 5;
const SIGKILL: u8 = 9;
const SIGSEGV: u8 = 11;

/// What to do after a packet.
enum Flow {
    /// Send this reply.
    Send(Vec<u8>),
    /// Send nothing.
    Silent,
    /// Close the connection after sending nothing more.
    Close,
    /// GDB went away, or the server is shutting down.
    Gone,
}

impl Flow {
    fn text(s: impl AsRef<str>) -> Flow {
        Flow::Send(s.as_ref().as_bytes().to_vec())
    }

    fn ok() -> Flow {
        Flow::text("OK")
    }

    fn empty() -> Flow {
        Flow::Send(Vec::new())
    }
}

/// A breakpoint or watchpoint GDB asked for.
#[derive(Clone, Debug)]
struct Point<T> {
    /// The server's handle when GDB's request set it; `None` when another client's point
    /// at the same address serves GDB too, which GDB then never removes.
    owned: Option<T>,
    /// Whether GDB wants it now. GDB removes every breakpoint when the core stops and
    /// inserts them again before it runs, so removals are only carried out when the core
    /// next runs, and only for points GDB has not inserted again by then.
    wanted: bool,
}

/// A watchpoint's shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Watch {
    length: u32,
    access: WatchAccess,
}

/// `load` data waiting for vFlashDone.
#[derive(Debug, Default)]
struct FlashLoad {
    /// Bytes to program, by start address, merged where they touch.
    data: BTreeMap<u64, Vec<u8>>,
    /// Ranges GDB asked to erase.
    erase: Vec<(u64, u64)>,
}

impl FlashLoad {
    fn write(&mut self, address: u64, bytes: &[u8]) {
        if let Some((&start, data)) = self.data.range_mut(..=address).next_back()
            && start + data.len() as u64 == address
        {
            data.extend_from_slice(bytes);
            return;
        }
        self.data.insert(address, bytes.to_vec());
    }

    fn is_empty(&self) -> bool {
        self.data.is_empty() && self.erase.is_empty()
    }

    /// What to program: the bytes GDB wrote, with the bytes of the ranges it erased that
    /// it did not write as 0xFF, so that they end up erased as GDB expects rather than
    /// keeping their old contents. Entries are sorted and do not overlap.
    fn image(&self) -> BTreeMap<u64, Vec<u8>> {
        let mut erase = self.erase.clone();
        erase.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (start, len) in erase {
            let end = start.saturating_add(len);
            match merged.last_mut() {
                Some((_, last_end)) if start <= *last_end => *last_end = (*last_end).max(end),
                _ => merged.push((start, end)),
            }
        }
        let mut image: BTreeMap<u64, Vec<u8>> = merged
            .iter()
            .map(|&(start, end)| (start, vec![0xFF; (end - start) as usize]))
            .collect();
        for (&start, bytes) in &self.data {
            let end = start + bytes.len() as u64;
            // The parts of this block outside every erased range, as (start, end).
            let mut outside = vec![(start, end)];
            for &(e_start, e_end) in &merged {
                let from = start.max(e_start);
                let to = end.min(e_end);
                if from >= to {
                    continue;
                }
                let fill = image.get_mut(&e_start).expect("an entry per erased range");
                fill[(from - e_start) as usize..(to - e_start) as usize]
                    .copy_from_slice(&bytes[(from - start) as usize..(to - start) as usize]);
                outside = outside
                    .into_iter()
                    .flat_map(|(a, b)| [(a, b.min(from)), (a.max(to), b)])
                    .filter(|&(a, b)| a < b)
                    .collect();
            }
            for (a, b) in outside {
                image.insert(
                    a,
                    bytes[(a - start) as usize..(b - start) as usize].to_vec(),
                );
            }
        }
        image
    }
}

struct Conn<W> {
    inner: Arc<Inner>,
    writer: WriteHalf<W>,
    rx: mpsc::Receiver<Incoming>,
    stop: watch::Receiver<bool>,
    /// Packets that arrived while the core ran, answered once it stops.
    backlog: VecDeque<Vec<u8>>,
    /// Whether packets are still acknowledged (until QStartNoAckMode).
    ack: bool,
    /// The last packet sent, for GDB's requests to send it again.
    last: Vec<u8>,
    /// GDB shows `E.text` error replies.
    error_text: bool,
    /// GDB understands the `hwbreak` stop reason.
    hwbreak: bool,
    /// Extended mode (`target extended-remote`): the connection outlives the program.
    extended: bool,
    /// GDB interrupted the current run with Ctrl-C.
    interrupted: bool,
    breakpoints: BTreeMap<u64, Point<BreakpointHandle>>,
    watchpoints: BTreeMap<u64, Point<Watch>>,
    load: FlashLoad,
    /// Where GDB wrote blocks of at least [`VECTOR_TABLE_MIN`] bytes with `X` or `M`, at
    /// addresses aligned as a vector table must be: where `load` put the sections of a
    /// program in RAM, one of which starts with its vector table. Resets look for the
    /// table there, for chips that cannot be reset and start the program again from it.
    ram_loads: BTreeSet<u64>,
    /// The last few values GDB wrote to PC, oldest first. `load` writes the program's
    /// entry point there, which tells its vector table apart from other blocks in
    /// [`ram_loads`](Self::ram_loads).
    pc_writes: VecDeque<u32>,
}

/// The smallest Cortex-M vector table: the stack pointer and 15 exception vectors. Smaller
/// writes are variables and the like, not a program.
const VECTOR_TABLE_MIN: u64 = 64;

/// The alignment `VTOR` needs at the least.
const VECTOR_TABLE_ALIGN: u64 = 128;

/// The most places [`Conn::ram_loads`] remembers; a program has a few sections.
const RAM_LOADS_MAX: usize = 32;

/// The most values [`Conn::pc_writes`] remembers.
const PC_WRITES_MAX: usize = 8;

/// The register GDB numbers with `number`, in hex.
fn register<'a>(inner: &'a Inner, number: &[u8]) -> ApiResult<&'a Reg> {
    packet::number(number)
        .and_then(|n| inner.target.regs.get(n as usize))
        .ok_or_else(|| ApiError::invalid_params("no such register"))
}

/// Serves one connection until GDB leaves or the server shuts down.
pub(crate) async fn serve<S>(inner: Arc<Inner>, stream: S) -> std::io::Result<()>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (mut reader, writer) = tokio::io::split(stream);
    let (tx, rx) = mpsc::channel(64);
    let read_task = tokio::spawn(async move {
        let mut decoder = Decoder::default();
        let mut buf = vec![0u8; 8192];
        loop {
            let n = match reader.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            for incoming in decoder.push(&buf[..n]) {
                if tx.send(incoming).await.is_err() {
                    return;
                }
            }
        }
    });
    let mut conn = Conn {
        stop: inner.stop.subscribe(),
        inner,
        writer,
        rx,
        backlog: VecDeque::new(),
        ack: true,
        last: Vec::new(),
        error_text: false,
        hwbreak: false,
        extended: false,
        interrupted: false,
        breakpoints: BTreeMap::new(),
        watchpoints: BTreeMap::new(),
        load: FlashLoad::default(),
        ram_loads: BTreeSet::new(),
        pc_writes: VecDeque::new(),
    };
    let result = conn.run().await;
    conn.clean_up().await;
    read_task.abort();
    result
}

impl<W: AsyncRead + AsyncWrite + Send + Unpin> Conn<W> {
    async fn run(&mut self) -> std::io::Result<()> {
        loop {
            let packet = match self.backlog.pop_front() {
                Some(p) => p,
                None => match self.recv().await {
                    None => return Ok(()),
                    Some(Incoming::Packet(p)) => {
                        self.acknowledge().await?;
                        p
                    }
                    Some(other) => {
                        self.control(other).await?;
                        continue;
                    }
                },
            };
            match self.handle(&packet).await {
                Flow::Send(reply) => self.send(&reply).await?,
                Flow::Silent => {}
                Flow::Close | Flow::Gone => return Ok(()),
            }
        }
    }

    /// The next thing GDB sends, or `None` once it disconnects or the server shuts down.
    async fn recv(&mut self) -> Option<Incoming> {
        if *self.stop.borrow() {
            return None;
        }
        tokio::select! {
            incoming = self.rx.recv() => incoming,
            _ = self.stop.changed() => None,
        }
    }

    /// Handles what is not a packet: a request to resend, a corrupt packet, or an
    /// interrupt while the core is already stopped, which needs nothing.
    async fn control(&mut self, incoming: Incoming) -> std::io::Result<()> {
        match incoming {
            Incoming::Nack => {
                let last = self.last.clone();
                self.write_raw(&last).await
            }
            Incoming::Corrupt if self.ack => self.write_raw(b"-").await,
            _ => Ok(()),
        }
    }

    async fn acknowledge(&mut self) -> std::io::Result<()> {
        if self.ack {
            self.write_raw(b"+").await?;
        }
        Ok(())
    }

    async fn write_raw(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.writer.write_all(bytes).await?;
        self.writer.flush().await
    }

    async fn send(&mut self, payload: &[u8]) -> std::io::Result<()> {
        let framed = packet::frame(payload);
        self.write_raw(&framed).await?;
        self.last = framed;
        Ok(())
    }

    /// Prints `text` in GDB's console. GDB shows these while the core runs and while a
    /// monitor command runs, before the answer.
    async fn console(&mut self, text: &str) -> std::io::Result<()> {
        let mut line = text.trim_end().to_owned();
        line.push('\n');
        let payload = format!("O{}", hex(line.as_bytes()));
        self.send(payload.as_bytes()).await
    }

    /// An error as GDB shows it: its text where GDB supports that, a number otherwise.
    /// An error reply. GDB shows only the error number unless it negotiated
    /// `error-message`, so the message also goes to the server's log, where the person who
    /// started the server can see why, for example, attaching failed. Memory outside the
    /// target's map is left out: GDB reads it routinely while it unwinds the stack.
    fn error(&self, e: &ApiError) -> Flow {
        if e.kind != ErrorKind::OutOfRange {
            self.inner
                .log(&format!("refused GDB: {}", one_line(&e.message)));
        }
        if self.error_text {
            Flow::text(format!("E.{}", one_line(&e.message)))
        } else {
            Flow::text("E01")
        }
    }

    fn reply(&self, result: ApiResult<Flow>) -> Flow {
        result.unwrap_or_else(|e| self.error(&e))
    }

    async fn handle(&mut self, p: &[u8]) -> Flow {
        let Some(&first) = p.first() else {
            return Flow::empty();
        };
        let rest = &p[1..];
        match first {
            b'?' => {
                let r = self.attach().await;
                self.reply(r)
            }
            b'g' => {
                let r = self.read_g().await;
                self.reply(r)
            }
            b'G' => {
                let r = self.write_g(rest).await;
                self.reply(r)
            }
            b'p' => {
                let r = self.read_p(rest).await;
                self.reply(r)
            }
            b'P' => {
                let r = self.write_p(rest).await;
                self.reply(r)
            }
            b'm' => {
                let r = self.read_memory(rest).await;
                self.reply(r)
            }
            b'M' => {
                let r = self.write_memory(rest, false).await;
                self.reply(r)
            }
            b'X' => {
                let r = self.write_memory(rest, true).await;
                self.reply(r)
            }
            b'c' | b'C' => self.resume(false, resume_address(first, rest)).await,
            b's' | b'S' => self.resume(true, resume_address(first, rest)).await,
            b'Z' | b'z' => {
                let r = self.point(first == b'Z', rest).await;
                self.reply(r)
            }
            b'D' => {
                let r = self.detach().await;
                self.reply(r)
            }
            b'k' => {
                self.kill().await;
                if self.extended {
                    Flow::Silent
                } else {
                    Flow::Close
                }
            }
            b'!' => {
                self.extended = true;
                Flow::ok()
            }
            b'R' => {
                if let Err(e) = self.reset_halt().await {
                    self.inner
                        .log(&format!("GDB's restart failed: {}", e.message));
                }
                Flow::Silent
            }
            b'H' | b'T' => Flow::ok(),
            b'q' => self.query(rest).await,
            b'Q' => {
                if rest == b"StartNoAckMode" {
                    // The OK still goes out acknowledged; GDB stops after it.
                    let flow = Flow::ok();
                    if let Flow::Send(reply) = &flow
                        && self.send(reply).await.is_err()
                    {
                        return Flow::Gone;
                    }
                    self.ack = false;
                    Flow::Silent
                } else {
                    Flow::empty()
                }
            }
            b'v' => self.v_packet(rest).await,
            _ => Flow::empty(),
        }
    }

    // Queries.

    async fn query(&mut self, q: &[u8]) -> Flow {
        let text = String::from_utf8_lossy(q);
        let (name, args) = text.split_once(':').unwrap_or((&text, ""));
        match name {
            "Supported" => {
                for feature in args.split(';') {
                    match feature {
                        "error-message+" => self.error_text = true,
                        "hwbreak+" => self.hwbreak = true,
                        _ => {}
                    }
                }
                let mut reply = format!(
                    "PacketSize={PACKET_SIZE:x};qXfer:features:read+;QStartNoAckMode+;vContSupported+;swbreak+;hwbreak+"
                );
                if self.inner.target.memory_map.is_some() {
                    reply.push_str(";qXfer:memory-map:read+");
                }
                if self.error_text {
                    reply.push_str(";error-message+");
                }
                Flow::text(reply)
            }
            "Xfer" => self.xfer(args),
            "Attached" => Flow::text("1"),
            "C" => Flow::text(format!("QC{THREAD}")),
            "fThreadInfo" => Flow::text(format!("m{THREAD}")),
            "sThreadInfo" => Flow::text("l"),
            "Symbol" => Flow::ok(),
            _ if name.starts_with("ThreadExtraInfo") => {
                let what = format!("{} (core {})", self.inner.target.chip, 0);
                Flow::text(hex(what.as_bytes()))
            }
            _ if let Some(command) = name.strip_prefix("Rcmd,") => {
                let command = unhex(command.as_bytes())
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default();
                self.monitor(&command).await
            }
            _ => Flow::empty(),
        }
    }

    /// `qXfer:object:read:annex:offset,length`.
    fn xfer(&self, args: &str) -> Flow {
        let mut parts = args.splitn(4, ':');
        let (Some(object), Some("read"), Some(annex), Some(range)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Flow::empty();
        };
        let document = match (object, annex) {
            ("features", "target.xml") => &self.inner.target.description,
            ("memory-map", "") => match &self.inner.target.memory_map {
                Some(map) => map,
                None => return Flow::empty(),
            },
            ("features" | "memory-map", _) => return Flow::text("E00"),
            _ => return Flow::empty(),
        };
        let Some((offset, length)) = address_length(range.as_bytes()) else {
            return Flow::text("E00");
        };
        let bytes = document.as_bytes();
        let start = (offset as usize).min(bytes.len());
        let end = start.saturating_add(length as usize).min(bytes.len());
        let mut reply = vec![if end == bytes.len() { b'l' } else { b'm' }];
        reply.extend_from_slice(&bytes[start..end]);
        Flow::Send(reply)
    }

    /// `qRcmd`: a `monitor` command. A failed command prints its error on
    /// GDB's console and still answers `OK`, as OpenOCD and pyOCD do: GDB
    /// reports any error reply to `qRcmd` as "Protocol error with Rcmd", which
    /// hides the real message and aborts IDE launch sequences over a command
    /// as harmless as an unsupported reset mode.
    async fn monitor(&mut self, command: &str) -> Flow {
        let vector_table = if command.trim_start().starts_with("reset") {
            self.loaded_vector_table().await
        } else {
            None
        };
        let output = match crate::monitor::run(&self.inner, command, vector_table).await {
            Ok(output) => output,
            Err(e) => format!("error: {}", e.message),
        };
        for line in output.lines() {
            if self.console(line).await.is_err() {
                return Flow::Gone;
            }
        }
        Flow::ok()
    }

    // `v` packets.

    async fn v_packet(&mut self, v: &[u8]) -> Flow {
        if v == b"Cont?" {
            return Flow::text("vCont;c;C;s;S;t");
        }
        if let Some(actions) = v.strip_prefix(b"Cont;") {
            return self.v_cont(actions).await;
        }
        if let Some(args) = v.strip_prefix(b"FlashErase:") {
            return match address_length(args) {
                Some(range) => {
                    self.load.erase.push(range);
                    Flow::ok()
                }
                None => Flow::text("E00"),
            };
        }
        if let Some(args) = v.strip_prefix(b"FlashWrite:") {
            let Some(colon) = args.iter().position(|&b| b == b':') else {
                return Flow::text("E00");
            };
            let Some(address) = number(&args[..colon]) else {
                return Flow::text("E00");
            };
            self.load.write(address, &args[colon + 1..]);
            return Flow::ok();
        }
        if v == b"FlashDone" {
            let r = self.flash_done().await;
            return self.reply(r);
        }
        if v.starts_with(b"Run") {
            // `run` in extended mode: start the program again from reset.
            let r = async {
                self.reset_halt().await?;
                self.stop_reply_now(SIGTRAP).await
            }
            .await;
            return self.reply(r);
        }
        if v.starts_with(b"Attach;") {
            let r = self.attach().await;
            return self.reply(r);
        }
        if v.starts_with(b"Kill") {
            self.kill().await;
            return Flow::ok();
        }
        Flow::empty()
    }

    /// `vCont;action[:thread];...`: one thread, so the first action decides.
    async fn v_cont(&mut self, actions: &[u8]) -> Flow {
        let action = actions.split(|&b| b == b';').next().unwrap_or_default();
        let (verb, _thread) = match action.iter().position(|&b| b == b':') {
            Some(i) => (&action[..i], Some(&action[i + 1..])),
            None => (action, None),
        };
        match verb.first() {
            Some(b'c' | b'C') => self.resume(false, None).await,
            Some(b's' | b'S') => self.resume(true, None).await,
            Some(b't') => {
                let r = self.halt().await.map(|()| Flow::ok());
                self.reply(r)
            }
            _ => Flow::empty(),
        }
    }

    // Attaching and the stop reply.

    /// `?`: halts the core if it runs, since GDB expects it stopped, and says why it is.
    async fn attach(&mut self) -> ApiResult<Flow> {
        let status = self
            .inner
            .call(SessionStatus {
                session: Some(self.inner.session),
            })
            .await?;
        let state = status
            .state
            .unwrap_or_else(|| State::new(self.inner.session, RunState::Unknown));
        if !matches!(state.run, RunState::Halted | RunState::LockedUp) {
            self.halt().await?;
            return self.stop_reply_now(SIGTRAP).await;
        }
        let signal = match state.halt_reason {
            Some(HaltReason::Fault { .. } | HaltReason::Lockup) => SIGSEGV,
            _ => SIGTRAP,
        };
        Ok(Flow::Send(stop_packet(signal, "")))
    }

    async fn halt(&self) -> ApiResult<()> {
        self.inner
            .call(CoreHalt {
                session: Some(self.inner.session),
                core: Some(0),
            })
            .await
            .map(|_| ())
    }

    /// The vector table of the program GDB loaded into RAM, if it did: a place in
    /// [`ram_loads`](Self::ram_loads) whose first two words could be a stack pointer and a
    /// Thumb reset vector. Other blocks written there (a `restore` of data, say) can look
    /// like that by chance, so a table whose reset vector GDB wrote to PC, as `load` does
    /// with the entry point, comes first, the latest such write winning; without one, the
    /// lowest. The debug server checks it further before using it.
    async fn loaded_vector_table(&self) -> Option<Addr> {
        if !self.inner.target.is_arm() {
            return None;
        }
        let mut tables = Vec::new();
        for &address in &self.ram_loads {
            let Ok(reply) = self
                .inner
                .call(MemRead {
                    session: Some(self.inner.session),
                    address: Some(Addr(address)),
                    symbol: None,
                    length: Some(8),
                    format: MemFormat::Hex,
                })
                .await
            else {
                continue;
            };
            let Some(bytes) = reply.data.data.and_then(|h| unhex(h.as_bytes())) else {
                continue;
            };
            let word = |i: usize| {
                bytes
                    .get(4 * i..4 * i + 4)
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            };
            if let (Some(stack), Some(reset)) = (word(0), word(1))
                && stack != 0
                && stack.is_multiple_of(4)
                && reset & 1 == 1
                && reset != u32::MAX
            {
                tables.push((Addr(address), reset & !1));
            }
        }
        self.pc_writes
            .iter()
            .rev()
            .find_map(|&pc| tables.iter().find(|&&(_, entry)| entry == pc & !1))
            .or(tables.first())
            .map(|&(address, _)| address)
    }

    async fn reset_halt(&self) -> ApiResult<()> {
        let vector_table = self.loaded_vector_table().await;
        self.inner
            .call(CoreReset {
                session: Some(self.inner.session),
                mode: ResetMode::Halt,
                vector_table,
            })
            .await
            .map(|_| ())
    }

    /// A stop reply for the core as it is now.
    async fn stop_reply_now(&self, signal: u8) -> ApiResult<Flow> {
        let status = self
            .inner
            .call(SessionStatus {
                session: Some(self.inner.session),
            })
            .await?;
        let signal = match status.state.and_then(|s| s.halt_reason) {
            Some(HaltReason::Fault { .. } | HaltReason::Lockup) => SIGSEGV,
            _ => signal,
        };
        Ok(Flow::Send(stop_packet(signal, "")))
    }

    // Registers.

    async fn read_registers(&self, regs: &[&Reg]) -> ApiResult<Vec<u8>> {
        let names: Vec<String> = regs.iter().flat_map(|r| r.api.iter().cloned()).collect();
        let reply = self
            .inner
            .call(CoreRegisters {
                session: Some(self.inner.session),
                core: Some(0),
                names: Some(names),
            })
            .await?;
        let values: BTreeMap<String, u64> = reply
            .data
            .registers
            .into_iter()
            .map(|r| (r.name, r.value.0))
            .collect();
        let mut out = Vec::new();
        for r in regs {
            for name in &r.api {
                let value = values.get(name).copied().ok_or_else(|| {
                    ApiError::internal(format!("core.registers did not return {name}"))
                })?;
                out.extend_from_slice(&value.to_le_bytes()[..r.api_bytes()]);
            }
        }
        Ok(out)
    }

    async fn write_register(&self, reg: &Reg, bytes: &[u8]) -> ApiResult<()> {
        if bytes.len() != reg.bytes() {
            return Err(ApiError::invalid_params(format!(
                "{} takes {} bytes",
                reg.name,
                reg.bytes()
            )));
        }
        for (name, part) in reg.api.iter().zip(bytes.chunks(reg.api_bytes())) {
            let mut word = [0u8; 8];
            word[..part.len()].copy_from_slice(part);
            let value = u64::from_le_bytes(word);
            self.inner
                .call(CoreWriteRegister {
                    session: Some(self.inner.session),
                    core: Some(0),
                    name: name.clone(),
                    value: RegValue(value),
                })
                .await?;
        }
        Ok(())
    }

    async fn read_g(&self) -> ApiResult<Flow> {
        let regs: Vec<&Reg> = self.inner.target.g_regs().collect();
        let bytes = self.read_registers(&regs).await?;
        Ok(Flow::text(hex(&bytes)))
    }

    async fn write_g(&mut self, data: &[u8]) -> ApiResult<Flow> {
        let bytes = unhex(data).ok_or_else(|| ApiError::invalid_params("G needs hex"))?;
        let inner = self.inner.clone();
        let mut at = 0;
        for reg in inner.target.g_regs() {
            let Some(value) = bytes.get(at..at + reg.bytes()) else {
                break;
            };
            self.write_register(reg, value).await?;
            self.note_pc(reg, value);
            at += reg.bytes();
        }
        Ok(Flow::ok())
    }

    /// Remembers a value GDB wrote to PC, which may be the entry point of a program it
    /// loaded.
    fn note_pc(&mut self, reg: &Reg, value: &[u8]) {
        if reg.name == "pc"
            && self.inner.target.is_arm()
            && let Ok(word) = <[u8; 4]>::try_from(value)
        {
            let pc = u32::from_le_bytes(word);
            self.pc_writes.retain(|&p| p != pc);
            if self.pc_writes.len() == PC_WRITES_MAX {
                self.pc_writes.pop_front();
            }
            self.pc_writes.push_back(pc);
        }
    }

    fn reg(&self, number: &[u8]) -> ApiResult<&Reg> {
        register(&self.inner, number)
    }

    async fn read_p(&self, args: &[u8]) -> ApiResult<Flow> {
        let reg = self.reg(args)?;
        let bytes = self.read_registers(&[reg]).await?;
        Ok(Flow::text(hex(&bytes)))
    }

    async fn write_p(&mut self, args: &[u8]) -> ApiResult<Flow> {
        let eq = args
            .iter()
            .position(|&b| b == b'=')
            .ok_or_else(|| ApiError::invalid_params("P needs n=value"))?;
        let inner = self.inner.clone();
        let reg = register(&inner, &args[..eq])?;
        let bytes =
            unhex(&args[eq + 1..]).ok_or_else(|| ApiError::invalid_params("P needs hex"))?;
        self.write_register(reg, &bytes).await?;
        self.note_pc(reg, &bytes);
        Ok(Flow::ok())
    }

    // Memory.

    async fn read_memory(&self, args: &[u8]) -> ApiResult<Flow> {
        let (address, length) =
            address_length(args).ok_or_else(|| ApiError::invalid_params("m needs addr,length"))?;
        let length = length.min(PACKET_SIZE as u64 / 2);
        let mut out = Vec::new();
        let mut at = address;
        while (at - address) < length {
            let n = (length - (at - address)).min(READ_CHUNK);
            let read = self
                .inner
                .call(MemRead {
                    session: Some(self.inner.session),
                    address: Some(Addr(at)),
                    symbol: None,
                    length: Some(n as u32),
                    format: MemFormat::Hex,
                })
                .await;
            let bytes = match read {
                Ok(r) => r
                    .data
                    .data
                    .and_then(|h| unhex(h.as_bytes()))
                    .ok_or_else(|| ApiError::internal("mem.read did not return hex"))?,
                // GDB takes a short read as far as the memory goes.
                Err(_) if !out.is_empty() => break,
                Err(e) => return Err(e),
            };
            if bytes.is_empty() {
                break;
            }
            at += bytes.len() as u64;
            out.extend(bytes);
        }
        Ok(Flow::text(hex(&out)))
    }

    async fn write_memory(&mut self, args: &[u8], binary: bool) -> ApiResult<Flow> {
        let colon = args
            .iter()
            .position(|&b| b == b':')
            .ok_or_else(|| ApiError::invalid_params("memory writes need addr,length:data"))?;
        let (address, length) = address_length(&args[..colon])
            .ok_or_else(|| ApiError::invalid_params("memory writes need addr,length"))?;
        let data = if binary {
            args[colon + 1..].to_vec()
        } else {
            unhex(&args[colon + 1..]).ok_or_else(|| ApiError::invalid_params("M needs hex"))?
        };
        if length == 0 {
            // GDB probes for X support with an empty write.
            return Ok(Flow::ok());
        }
        if data.len() as u64 != length {
            return Err(ApiError::invalid_params(format!(
                "the write says {length} bytes but carries {}",
                data.len()
            )));
        }
        self.inner
            .call(MemWrite {
                session: Some(self.inner.session),
                address: Addr(address),
                hex: Some(hex(&data)),
                words: None,
                verify: false,
            })
            .await?;
        if length >= VECTOR_TABLE_MIN
            && address.is_multiple_of(VECTOR_TABLE_ALIGN)
            && self.ram_loads.len() < RAM_LOADS_MAX
        {
            self.ram_loads.insert(address);
        }
        Ok(Flow::ok())
    }

    // Breakpoints and watchpoints.

    /// `Z`/`z` type,addr,kind.
    async fn point(&mut self, insert: bool, args: &[u8]) -> ApiResult<Flow> {
        let args = args.split(|&b| b == b';').next().unwrap_or_default();
        let mut fields = args.split(|&b| b == b',');
        let (Some(kind), Some(address), Some(size)) = (
            fields.next().and_then(number),
            fields.next().and_then(number),
            fields.next().and_then(number),
        ) else {
            return Err(ApiError::invalid_params("Z needs type,addr,kind"));
        };
        let access = match kind {
            0 | 1 => None,
            2 => Some(WatchAccess::Write),
            3 => Some(WatchAccess::Read),
            4 => Some(WatchAccess::ReadWrite),
            _ => return Ok(Flow::empty()),
        };
        match (access, insert) {
            (None, true) => self.insert_breakpoint(address).await?,
            (None, false) => {
                if let Some(b) = self.breakpoints.get_mut(&address) {
                    b.wanted = false;
                }
            }
            (Some(access), true) => {
                let watch = Watch {
                    length: u32::try_from(size).unwrap_or(u32::MAX),
                    access,
                };
                self.insert_watchpoint(address, watch).await?;
            }
            (Some(_), false) => {
                if let Some(w) = self.watchpoints.get_mut(&address) {
                    w.wanted = false;
                }
            }
        }
        Ok(Flow::ok())
    }

    async fn insert_breakpoint(&mut self, address: u64) -> ApiResult<()> {
        if let Some(b) = self.breakpoints.get_mut(&address) {
            b.wanted = true;
            return Ok(());
        }
        let session = Some(self.inner.session);
        // A breakpoint another client set at the address stops the core for GDB too.
        // Setting it again would take over its condition, and removing it later would
        // take it away from its owner, so GDB borrows it instead.
        let theirs = self
            .inner
            .call(BreakpointList { session })
            .await?
            .data
            .breakpoints
            .iter()
            .any(|b| b.location.address.0 == address);
        if theirs {
            self.breakpoints.insert(
                address,
                Point {
                    owned: None,
                    wanted: true,
                },
            );
            return Ok(());
        }
        let set = BreakpointSet {
            session,
            location: format!("{address:#010x}"),
            condition: None,
            hit_count: None,
        };
        // Every comparator in use: points GDB removed may still hold some.
        let info = match self.inner.call(set.clone()).await {
            Err(e) if e.kind == ErrorKind::Busy && self.has_unwanted() => {
                self.remove_unwanted().await;
                self.inner.call(set).await?
            }
            other => other?,
        };
        self.breakpoints.insert(
            address,
            Point {
                owned: Some(info.data.breakpoint),
                wanted: true,
            },
        );
        Ok(())
    }

    async fn insert_watchpoint(&mut self, address: u64, watch: Watch) -> ApiResult<()> {
        if let Some(w) = self.watchpoints.get_mut(&address) {
            match w.owned {
                Some(have) if have == watch => {
                    w.wanted = true;
                    return Ok(());
                }
                None => {
                    w.wanted = true;
                    return Ok(());
                }
                Some(_) if w.wanted => {
                    return Err(ApiError::invalid_params(format!(
                        "a different watchpoint is already set at {address:#010x}"
                    )));
                }
                // An unwanted one of another shape is replaced below.
                Some(_) => {}
            }
        }
        let session = Some(self.inner.session);
        if !self.watchpoints.contains_key(&address) {
            let theirs = self
                .inner
                .call(WatchpointList { session })
                .await?
                .data
                .watchpoints
                .iter()
                .any(|w| w.address.0 == address);
            if theirs {
                self.watchpoints.insert(
                    address,
                    Point {
                        owned: None,
                        wanted: true,
                    },
                );
                return Ok(());
            }
        }
        let set = WatchpointSet {
            session,
            address: Some(Addr(address)),
            symbol: None,
            length: Some(watch.length),
            access: watch.access,
        };
        match self.inner.call(set.clone()).await {
            Err(e) if e.kind == ErrorKind::Busy && self.has_unwanted() => {
                self.remove_unwanted().await;
                self.inner.call(set).await?;
            }
            other => {
                other?;
            }
        }
        self.watchpoints.insert(
            address,
            Point {
                owned: Some(watch),
                wanted: true,
            },
        );
        Ok(())
    }

    fn has_unwanted(&self) -> bool {
        self.breakpoints.values().any(|b| !b.wanted) || self.watchpoints.values().any(|w| !w.wanted)
    }

    /// Takes the points GDB no longer wants off the target.
    async fn remove_unwanted(&mut self) {
        let session = Some(self.inner.session);
        let gone: Vec<(u64, Option<BreakpointHandle>)> = self
            .breakpoints
            .iter()
            .filter(|(_, b)| !b.wanted)
            .map(|(a, b)| (*a, b.owned))
            .collect();
        for (address, handle) in gone {
            if let Some(handle) = handle
                && let Err(e) = self
                    .inner
                    .call(BreakpointClear {
                        session,
                        breakpoint: Some(handle),
                        location: None,
                        all: false,
                    })
                    .await
                && e.kind != ErrorKind::NotFound
            {
                self.inner.log(&format!(
                    "could not clear the breakpoint at {address:#010x}: {}",
                    e.message
                ));
            }
            self.breakpoints.remove(&address);
        }
        let gone: Vec<(u64, bool)> = self
            .watchpoints
            .iter()
            .filter(|(_, w)| !w.wanted)
            .map(|(a, w)| (*a, w.owned.is_some()))
            .collect();
        for (address, owned) in gone {
            if owned
                && let Err(e) = self
                    .inner
                    .call(WatchpointClear {
                        session,
                        address: Some(Addr(address)),
                        all: false,
                    })
                    .await
                && e.kind != ErrorKind::NotFound
            {
                self.inner.log(&format!(
                    "could not clear the watchpoint at {address:#010x}: {}",
                    e.message
                ));
            }
            self.watchpoints.remove(&address);
        }
    }

    /// Takes every point GDB set off the target.
    async fn remove_all(&mut self) {
        for b in self.breakpoints.values_mut() {
            b.wanted = false;
        }
        for w in self.watchpoints.values_mut() {
            w.wanted = false;
        }
        self.remove_unwanted().await;
    }

    // Run control.

    async fn resume(&mut self, step: bool, address: Option<u64>) -> Flow {
        if let Some(pc) = address {
            let pc_reg = self.inner.target.regs.iter().position(|r| r.name == "pc");
            if let Some(reg) = pc_reg.map(|i| self.inner.target.regs[i].clone())
                && let Err(e) = self
                    .write_register(&reg, &pc.to_le_bytes()[..reg.bytes()])
                    .await
            {
                return self.error(&e);
            }
        }
        if step {
            return self.step().await;
        }
        self.remove_unwanted().await;
        self.interrupted = false;
        self.run_until_stop().await
    }

    async fn step(&mut self) -> Flow {
        let stepped = self
            .inner
            .call(CoreStep {
                session: Some(self.inner.session),
                core: Some(0),
                mode: StepMode::Instruction,
                count: 1,
            })
            .await;
        match stepped {
            Ok(reply) => {
                let faulted = matches!(
                    reply.state.as_ref().and_then(|s| s.halt_reason.as_ref()),
                    Some(HaltReason::Fault { .. } | HaltReason::Lockup)
                );
                if faulted {
                    let text = format!(
                        "dseg: the step took a fault. {} `monitor fault` explains it.",
                        sentence(&reply.summary)
                    );
                    if self.console(&text).await.is_err() {
                        return Flow::Gone;
                    }
                    return Flow::Send(stop_packet(SIGSEGV, ""));
                }
                Flow::Send(stop_packet(SIGTRAP, ""))
            }
            Err(e) => self.error(&e),
        }
    }

    /// Runs the core until it stops, answering GDB's interrupts meanwhile, and returns the
    /// stop reply.
    async fn run_until_stop(&mut self) -> Flow {
        loop {
            let inner = self.inner.clone();
            let mut run = Box::pin(async move {
                inner
                    .call(CoreRunUntil {
                        session: Some(inner.session),
                        core: Some(0),
                        until: Vec::new(),
                        timeout_ms: RUN_WAIT_MS,
                        on_timeout: OnTimeout::KeepRunning,
                    })
                    .await
            });
            let result = loop {
                tokio::select! {
                    result = &mut run => break result,
                    incoming = self.recv() => match incoming {
                        Some(Incoming::Interrupt) => {
                            self.interrupted = true;
                            if let Err(e) = self.halt().await {
                                let text = format!("dseg: cannot halt the core: {}", e.message);
                                if self.console(&text).await.is_err() {
                                    return self.abandon(run).await;
                                }
                            }
                        }
                        Some(Incoming::Packet(p)) => {
                            if self.acknowledge().await.is_err() {
                                return self.abandon(run).await;
                            }
                            self.backlog.push_back(p);
                        }
                        Some(other) => {
                            if self.control(other).await.is_err() {
                                return self.abandon(run).await;
                            }
                        }
                        None => return self.abandon(run).await,
                    },
                }
            };
            match result {
                // The core still runs: wait again.
                Ok(outcome) if outcome.data.stopped_by == StopKind::Timeout => {}
                Ok(outcome) => return self.stopped(outcome).await,
                Err(e) if e.kind == ErrorKind::LeaseHeld => return self.wait_for_others(&e).await,
                Err(e) => return self.run_failed(&e).await,
            }
        }
    }

    /// GDB left, or the server is shutting down, while the core runs: releases control,
    /// which ends the run on the debug server, and lets the core run on.
    async fn abandon<F: std::future::Future<Output = ApiResult<Reply<RunOutcome>>>>(
        &self,
        run: std::pin::Pin<Box<F>>,
    ) -> Flow {
        let _ = self
            .inner
            .call(LeaseRelease {
                session: Some(self.inner.session),
            })
            .await;
        let _ = tokio::time::timeout(ABANDON_WAIT, run).await;
        Flow::Gone
    }

    /// The stop reply after a run, with a line in GDB's console when GDB did not cause the
    /// stop: a fault, or a halt by another client.
    async fn stopped(&mut self, outcome: Reply<RunOutcome>) -> Flow {
        let reason = outcome.state.as_ref().and_then(|s| s.halt_reason.clone());
        let others = outcome
            .state
            .as_ref()
            .and_then(|s| s.controlled_by.clone())
            .map_or(String::new(), |who| {
                format!(" {who} controls the core now.")
            });
        let (signal, extra, note) = match (outcome.data.stopped_by, reason) {
            (StopKind::Fault, _) | (_, Some(HaltReason::Fault { .. } | HaltReason::Lockup)) => (
                SIGSEGV,
                String::new(),
                Some(format!(
                    "{} `monitor fault` has the detail.",
                    sentence(&outcome.summary)
                )),
            ),
            (_, Some(HaltReason::Watchpoint { address })) => {
                (SIGTRAP, self.watch_stop(address.map(|a| a.0)), None)
            }
            (StopKind::Breakpoint, _) | (_, Some(HaltReason::Breakpoint { .. })) => {
                let extra = if self.hwbreak { "hwbreak:;" } else { "" };
                (SIGTRAP, extra.to_owned(), None)
            }
            (_, Some(HaltReason::Request)) if self.interrupted => (SIGINT, String::new(), None),
            (
                _,
                Some(
                    HaltReason::Request
                    | HaltReason::RttMatch { .. }
                    | HaltReason::Condition { .. }
                    | HaltReason::Timeout,
                ),
            ) => (
                SIGINT,
                String::new(),
                Some(format!("{}{others}", outcome.summary)),
            ),
            _ => (SIGTRAP, String::new(), None),
        };
        if let Some(note) = note
            && self.console(&format!("dseg: {note}")).await.is_err()
        {
            return Flow::Gone;
        }
        Flow::Send(stop_packet(signal, &extra))
    }

    /// `watch:addr;` (or `rwatch`, `awatch`) for a watchpoint stop.
    fn watch_stop(&self, address: Option<u64>) -> String {
        let hit = address
            .and_then(|a| self.watchpoints.get_key_value(&a))
            .or_else(|| {
                let mut wanted = self.watchpoints.iter().filter(|(_, w)| w.wanted);
                match (wanted.next(), wanted.next()) {
                    (Some(only), None) => Some(only),
                    _ => None,
                }
            });
        let Some((&at, point)) = hit else {
            return String::new();
        };
        let name = match point.owned.map(|w| w.access) {
            Some(WatchAccess::Read) => "rwatch",
            Some(WatchAccess::ReadWrite) => "awatch",
            _ => "watch",
        };
        format!("{name}:{at:x};")
    }

    /// Another client took control while the core ran. GDB still waits for the core to
    /// stop, so the server watches for the halt without controlling the core.
    async fn wait_for_others(&mut self, e: &ApiError) -> Flow {
        let text = format!("dseg: {}. GDB waits until the core halts.", e.message);
        if self.console(&text).await.is_err() {
            return Flow::Gone;
        }
        let session = Some(self.inner.session);
        let mut after = match self
            .inner
            .call(EventsWait {
                session,
                kinds: vec![EventKind::Halt, EventKind::Fault],
                after: None,
                timeout_ms: 0,
            })
            .await
        {
            Ok(w) => w.data.latest,
            Err(e) => return self.run_failed(&e).await,
        };
        loop {
            match self.inner.call(SessionStatus { session }).await {
                Ok(status) => {
                    if let Some(state) = &status.state
                        && matches!(state.run, RunState::Halted | RunState::LockedUp)
                    {
                        let outcome = Reply::new(
                            format!("The core halted: {}.", reason_text(state)),
                            RunOutcome {
                                stopped_by: StopKind::Halt,
                                condition: None,
                                elapsed_ms: 0,
                                fault: None,
                                rtt_match: None,
                                variable: None,
                                rtt_tail: None,
                            },
                        )
                        .with_state(state.clone());
                        return self.stopped(outcome).await;
                    }
                }
                Err(e) => return self.run_failed(&e).await,
            }
            let inner = self.inner.clone();
            let wait = async move {
                inner
                    .call(EventsWait {
                        session,
                        kinds: vec![EventKind::Halt, EventKind::Fault],
                        after: Some(after),
                        timeout_ms: 30_000,
                    })
                    .await
            };
            tokio::pin!(wait);
            let waited = loop {
                tokio::select! {
                    waited = &mut wait => break waited,
                    incoming = self.recv() => match incoming {
                        Some(Incoming::Interrupt) => {
                            self.interrupted = true;
                            if let Err(e) = self.halt().await {
                                let text = format!("dseg: cannot halt the core: {}", e.message);
                                if self.console(&text).await.is_err() {
                                    return Flow::Gone;
                                }
                            }
                        }
                        Some(Incoming::Packet(p)) => {
                            if self.acknowledge().await.is_err() {
                                return Flow::Gone;
                            }
                            self.backlog.push_back(p);
                        }
                        Some(other) => {
                            if self.control(other).await.is_err() {
                                return Flow::Gone;
                            }
                        }
                        None => return Flow::Gone,
                    },
                }
            };
            match waited {
                Ok(w) => after = w.data.latest.max(after),
                Err(e) => return self.run_failed(&e).await,
            }
        }
    }

    /// The run failed on the debug server: the probe or the session is gone, or the
    /// server itself. Says why in GDB's console and ends the program GDB sees, unless the
    /// core is in fact halted.
    async fn run_failed(&mut self, e: &ApiError) -> Flow {
        if self.console(&format!("dseg: {}", e.message)).await.is_err() {
            return Flow::Gone;
        }
        let halted = self
            .inner
            .call(SessionStatus {
                session: Some(self.inner.session),
            })
            .await
            .ok()
            .and_then(|s| s.state)
            .is_some_and(|s| matches!(s.run, RunState::Halted | RunState::LockedUp));
        if halted {
            Flow::Send(stop_packet(SIGTRAP, ""))
        } else {
            Flow::text(format!("X{SIGKILL:02x}"))
        }
    }

    /// `k` and `vKill`: takes GDB's points off the target and gives up control of the
    /// session, leaving the core halted. A microcontroller has no process to end, so
    /// "kill" stops the firmware where it is; GDB's `run` then resets it with `vRun`.
    async fn kill(&mut self) {
        self.remove_all().await;
        self.release_control().await;
        self.inner
            .log("GDB killed the program; the core stays halted");
    }

    /// `D`: takes GDB's points off the target, lets the core run, and gives up control
    /// of the session.
    async fn detach(&mut self) -> ApiResult<Flow> {
        self.remove_all().await;
        let session = Some(self.inner.session);
        let resumed = self
            .inner
            .call(CoreResume {
                session,
                core: Some(0),
            })
            .await;
        self.release_control().await;
        resumed?;
        self.inner.log("GDB detached; the core runs");
        Ok(Flow::ok())
    }

    // Loading flash.

    /// vFlashDone: programs what vFlashWrite sent with flash.program, which erases only
    /// the sectors the image touches, verifies, and resets the core halted at the reset
    /// vector. Bytes of the erased ranges that GDB did not write are programmed as 0xFF,
    /// so they read as erased afterwards. Erases with nothing to program are carried out
    /// with flash.erase.
    async fn flash_done(&mut self) -> ApiResult<Flow> {
        let load = std::mem::take(&mut self.load);
        if load.is_empty() {
            return Ok(Flow::ok());
        }
        let session = Some(self.inner.session);
        if load.data.is_empty() {
            for (address, length) in load.erase {
                let erased = self
                    .inner
                    .call(FlashErase {
                        session,
                        all: false,
                        address: Some(Addr(address)),
                        length: Some(u32::try_from(length).unwrap_or(u32::MAX)),
                        wait_ms: 600_000,
                    })
                    .await?;
                self.finish_job(erased.data.job, erased.data.job_state)
                    .await?;
                self.inner.log(&erased.summary);
            }
            return Ok(Flow::ok());
        }
        let bytes: usize = load.data.values().map(Vec::len).sum();
        // A new file of its own, readable only by this user, under an unpredictable name:
        // the temporary directory may be shared with other users, who must not be able to
        // plant a link at the name or swap the image before the debug server reads it.
        // It is removed when `file` is dropped.
        let mut file = tempfile::Builder::new()
            .prefix("dseg-gdb-load-")
            .suffix(".hex")
            .tempfile()
            .map_err(|e| ApiError::internal(format!("cannot create the image file: {e}")))?;
        std::io::Write::write_all(&mut file, intel_hex(&load.image()).as_bytes())
            .and_then(|()| file.as_file().sync_all())
            .map_err(|e| {
                ApiError::internal(format!("cannot write {}: {e}", file.path().display()))
            })?;
        let programmed = self
            .inner
            .call(FlashProgram {
                session,
                image: Some(file.path().to_string_lossy().into_owned()),
                base_address: None,
                verify: true,
                then: AfterFlash::ResetHalt,
                wait_ms: 600_000,
            })
            .await;
        let result = match programmed {
            Ok(r) => self
                .finish_job(r.data.job, r.data.job_state)
                .await
                .map(|()| r.summary),
            Err(e) => Err(e),
        };
        drop(file);
        match result {
            Ok(summary) => {
                self.inner
                    .log(&format!("GDB loaded {bytes} bytes into flash: {summary}"));
                Ok(Flow::ok())
            }
            Err(e) => {
                self.inner.log(&format!("GDB's load failed: {}", e.message));
                Err(e)
            }
        }
    }

    /// Waits for a flash job to finish; fails if it failed.
    async fn finish_job(&self, job: dseg_api::JobHandle, state: JobState) -> ApiResult<()> {
        let mut state = state;
        let mut error = None;
        while state == JobState::Running {
            let info = self
                .inner
                .call(JobWait {
                    job,
                    timeout_ms: 600_000,
                })
                .await?;
            state = info.data.job_state;
            error = info.data.error;
        }
        match state {
            JobState::Done => Ok(()),
            JobState::Cancelled => Err(ApiError::new(
                ErrorKind::Busy,
                "the flash job was cancelled before it finished",
            )),
            _ => Err(error.unwrap_or_else(|| ApiError::internal("the flash job failed"))),
        }
    }

    /// Run when the connection ends, however it ends.
    async fn clean_up(&mut self) {
        self.remove_all().await;
        self.resume_after_leaving().await;
        self.release_control().await;
    }

    /// When GDB goes without detaching while it still holds control, as when an IDE's
    /// Stop button drops the connection, lets a halted core run, the way a detach does,
    /// so that the firmware is not left stopped with no debugger to resume it. A core GDB
    /// killed, or one someone else has taken control of, is left as it is.
    async fn resume_after_leaving(&self) {
        let session = Some(self.inner.session);
        let mine = self
            .inner
            .call(LeaseStatus { session })
            .await
            .is_ok_and(|l| l.data.yours);
        if !mine {
            return;
        }
        let halted = self
            .inner
            .call(SessionStatus { session })
            .await
            .ok()
            .and_then(|s| s.state)
            .is_some_and(|s| s.run == RunState::Halted);
        if !halted {
            return;
        }
        match self
            .inner
            .call(CoreResume {
                session,
                core: Some(0),
            })
            .await
        {
            Ok(_) => self.inner.log("GDB left without detaching; the core runs"),
            Err(e) => self.inner.log(&format!(
                "GDB left without detaching, and the core could not be resumed: {}",
                e.message
            )),
        }
    }

    /// Gives up control of the session, if GDB has it, so that other clients need not
    /// wait for it to go idle.
    async fn release_control(&self) {
        let session = Some(self.inner.session);
        let mine = self
            .inner
            .call(LeaseStatus { session })
            .await
            .is_ok_and(|l| l.data.yours);
        if mine {
            let _ = self.inner.call(LeaseRelease { session }).await;
        }
    }
}

/// The address a `c addr` or `s addr` packet resumes at, if it gives one.
fn resume_address(first: u8, rest: &[u8]) -> Option<u64> {
    let rest = if matches!(first, b'C' | b'S') {
        // `C sig;addr`
        let semi = rest.iter().position(|&b| b == b';')?;
        &rest[semi + 1..]
    } else {
        rest
    };
    number(rest)
}

/// A `T` stop reply.
fn stop_packet(signal: u8, extra: &str) -> Vec<u8> {
    format!("T{signal:02x}{extra}thread:{THREAD};").into_bytes()
}

/// Why the core halted, in words.
fn reason_text(state: &State) -> String {
    state
        .halt_reason
        .as_ref()
        .map_or_else(|| "for an unknown reason".to_owned(), ToString::to_string)
}

/// `text` ending with a full stop.
fn sentence(text: &str) -> String {
    let text = text.trim_end();
    if text.ends_with(['.', '!', '?']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

/// The first line of `text`, for an `E.` reply.
fn one_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

/// An Intel HEX file holding `data`.
fn intel_hex(data: &BTreeMap<u64, Vec<u8>>) -> String {
    fn record(out: &mut String, kind: u8, address: u16, bytes: &[u8]) {
        let mut sum = bytes.len() as u8;
        sum = sum
            .wrapping_add((address >> 8) as u8)
            .wrapping_add(address as u8)
            .wrapping_add(kind);
        out.push_str(&format!(":{:02X}{address:04X}{kind:02X}", bytes.len()));
        for b in bytes {
            out.push_str(&format!("{b:02X}"));
            sum = sum.wrapping_add(*b);
        }
        out.push_str(&format!("{:02X}\n", sum.wrapping_neg()));
    }
    let mut out = String::new();
    let mut upper = None;
    for (&start, bytes) in data {
        let mut at = 0usize;
        while at < bytes.len() {
            let address = start + at as u64;
            let high = (address >> 16) as u16;
            if upper != Some(high) {
                record(&mut out, 0x04, 0, &high.to_be_bytes());
                upper = Some(high);
            }
            let low = (address & 0xFFFF) as usize;
            let n = (bytes.len() - at).min(16).min(0x1_0000 - low);
            record(&mut out, 0x00, low as u16, &bytes[at..at + n]);
            at += n;
        }
    }
    record(&mut out, 0x01, 0, &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erased_ranges_gdb_did_not_write_are_programmed_erased() {
        let mut load = FlashLoad::default();
        load.erase.push((0x0800_4000, 0x4000));
        load.erase.push((0x0800_0000, 0x4000));
        load.write(0x0800_0010, &[1, 2, 3]);
        // Runs past the second erased range.
        load.write(0x0800_7FFE, &[4, 5, 6, 7]);
        load.write(0x0900_0000, &[8]);
        let image = load.image();
        let starts: Vec<u64> = image.keys().copied().collect();
        assert_eq!(starts, [0x0800_0000, 0x0800_8000, 0x0900_0000]);
        let erased = &image[&0x0800_0000];
        assert_eq!(erased.len(), 0x8000);
        assert_eq!(erased[0x10..0x13], [1, 2, 3]);
        assert_eq!(erased[0x7FFE..], [4, 5]);
        assert!(erased[..0x10].iter().all(|&b| b == 0xFF));
        assert!(erased[0x13..0x7FFE].iter().all(|&b| b == 0xFF));
        assert_eq!(image[&0x0800_8000], [6, 7]);
        assert_eq!(image[&0x0900_0000], [8]);
    }

    #[test]
    fn intel_hex_splits_at_64k_boundaries() {
        let mut data = BTreeMap::new();
        data.insert(0x0800_FFF8u64, (0u8..20).collect::<Vec<_>>());
        let text = intel_hex(&data);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], ":020000040800F2");
        assert!(lines[1].starts_with(":08FFF800"));
        assert_eq!(lines[2], ":020000040801F1");
        assert!(lines[3].starts_with(":0C000000"));
        assert_eq!(*lines.last().unwrap(), ":00000001FF");
    }

    #[test]
    fn flash_writes_merge_when_they_touch() {
        let mut load = FlashLoad::default();
        load.write(0x100, &[1, 2]);
        load.write(0x102, &[3]);
        load.write(0x200, &[4]);
        assert_eq!(load.data.len(), 2);
        assert_eq!(load.data[&0x100], vec![1, 2, 3]);
    }

    #[test]
    fn resume_addresses_parse() {
        assert_eq!(resume_address(b'c', b""), None);
        assert_eq!(resume_address(b'c', b"8000400"), Some(0x0800_0400));
        assert_eq!(resume_address(b'C', b"05;8000400"), Some(0x0800_0400));
        assert_eq!(resume_address(b'C', b"05"), None);
    }

    #[test]
    fn stop_packets_name_the_thread() {
        assert_eq!(stop_packet(5, ""), b"T05thread:1;");
        assert_eq!(stop_packet(11, "hwbreak:;"), b"T0bhwbreak:;thread:1;");
    }
}
