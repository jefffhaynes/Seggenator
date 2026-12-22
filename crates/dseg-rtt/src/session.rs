//! An RTT session: finds the control block, keeps it attached across resets and reflashes,
//! decodes every channel into the shared log, and runs triggers.
//!
//! [`RttSession::poll`] drives everything over a blocking
//! [`MemoryAccess`](dseg_core::MemoryAccess). Asynchronous callers do the memory reads
//! themselves with the sans-IO steps of [`Rtt`] (through [`RttSession::rtt_mut`]) and hand
//! the outcome to [`RttSession::ingest`]; data from a probe that polls RTT in its own
//! firmware goes in the same way.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use dseg_core::MemoryAccess;
use regex::Regex;
use serde::Serialize;
use serde_json::json;

use crate::RttError;
use crate::clock::{Clock, SystemClock};
use crate::decode::{Decoder, DecoderContext, Format, decoder_for};
use crate::elf::Firmware;
use crate::layout::{Direction, Mode};
use crate::locate::Locate;
use crate::log::RttLog;
use crate::query::{Context, Query};
use crate::record::{Kind, Level, Record};
use crate::rtt::{PollOutput, Rtt, RttEvent};

/// How a session finds and decodes RTT.
#[derive(Clone, Debug)]
pub struct SessionConfig {
    /// How to find the control block.
    pub locate: Locate,
    /// Format per up channel; channels not listed use `default_format`.
    pub formats: BTreeMap<usize, Format>,
    /// Format for channels not in `formats`.
    pub default_format: Format,
    /// A custom regular expression for classifying text lines; see
    /// [`TextDecoder::with_line_format`](crate::decode::text::TextDecoder::with_line_format).
    pub line_format: Option<Regex>,
    /// Mode to put every up channel in while attached; the old modes come back on
    /// [`detach`](RttSession::detach). [`Mode::BlockIfFull`] loses nothing while the host
    /// reads, at the cost of stalling the target if the host stops.
    pub up_mode: Option<Mode>,
    /// The firmware image, for defmt.
    pub firmware: Option<Arc<Firmware>>,
    /// A label for the target, stored in every record, for merging boards.
    pub source: Option<String>,
}

impl SessionConfig {
    /// A configuration that finds the control block with `locate` and decodes every
    /// channel automatically.
    pub fn new(locate: Locate) -> Self {
        Self {
            locate,
            formats: BTreeMap::new(),
            default_format: Format::Auto,
            line_format: None,
            up_mode: None,
            firmware: None,
            source: None,
        }
    }
}

/// What to do when a trigger matches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Drop a marker on the timeline.
    Marker,
    /// Halt the core.
    Halt,
    /// Tell the caller to stop; `success` says whether the match is what it was waiting
    /// for (`--until`) or a failure (`--fail-on`).
    Stop {
        /// Whether the stop is a success.
        success: bool,
    },
}

/// A query that fires an action when a new record matches it.
#[derive(Clone, Debug)]
pub struct Trigger {
    /// Records that fire it. Only per-record terms apply; see [`Query::is_streamable`].
    pub query: Query,
    /// What it does.
    pub action: Action,
    /// Whether it fires only once.
    pub once: bool,
    fired: u64,
}

impl Trigger {
    /// A trigger that fires on every matching record, except that a
    /// [`Stop`](Action::Stop) trigger fires only on the first: the caller stops then, and
    /// a batch of records read at once would otherwise fire it once per matching record.
    pub fn new(query: Query, action: Action) -> Self {
        let once = matches!(action, Action::Stop { .. });
        Self {
            query,
            action,
            once,
            fired: 0,
        }
    }

    /// Makes the trigger fire only once.
    pub fn once(mut self) -> Self {
        self.once = true;
        self
    }

    /// How many times it has fired.
    pub fn fired(&self) -> u64 {
        self.fired
    }
}

/// A trigger that fired.
#[derive(Clone, Debug, Serialize)]
pub struct Fired {
    /// Index of the trigger in the order they were added.
    pub trigger: usize,
    /// What it does.
    pub action: Action,
    /// The record that fired it.
    pub seq: u64,
    /// That record's text.
    pub text: String,
}

/// What one poll did.
#[derive(Clone, Debug, Default, Serialize)]
pub struct PollReport {
    /// Sequence numbers of the records it added.
    pub records: std::ops::Range<u64>,
    /// Bytes read from the target.
    pub bytes: usize,
    /// Whether RTT is attached after the poll.
    pub attached: bool,
    /// Triggers that fired.
    pub fired: Vec<Fired>,
    /// How long to wait before the next poll.
    #[serde(skip)]
    pub next_poll: Duration,
    /// Why RTT is not attached, while it is searching.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
}

impl PollReport {
    /// Whether a trigger asked the caller to stop, and if so whether that is a success.
    pub fn stop(&self) -> Option<bool> {
        self.fired.iter().find_map(|f| match f.action {
            Action::Stop { success } => Some(success),
            _ => None,
        })
    }
}

/// Live state of one channel, for listings.
#[derive(Clone, Debug, Serialize)]
pub struct ChannelStatus {
    /// Up or down.
    pub direction: Direction,
    /// Index within its direction.
    pub index: usize,
    /// Firmware's name for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Ring buffer size.
    pub size: u32,
    /// Ring buffer address.
    pub buffer: u32,
    /// Operating mode.
    pub mode: Mode,
    /// Decoder format, for up channels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<Format>,
    /// Bytes moved so far.
    pub bytes: u64,
    /// Times the buffer was found full.
    pub full: u64,
}

/// Counters of a session.
#[derive(Clone, Debug, Default, Serialize)]
pub struct SessionStats {
    /// Polls run.
    pub polls: u64,
    /// Bytes read from up channels.
    pub bytes_up: u64,
    /// Bytes written to down channels.
    pub bytes_down: u64,
    /// Times the control block was attached.
    pub attaches: u64,
    /// Times the target re-initialised RTT while attached (normally resets).
    pub reinits: u64,
}

/// Something that halts the core for a trigger, such as an engine session's `halt`.
pub type HaltHook = Box<dyn FnMut() -> Result<(), String> + Send>;

/// Address of the Cortex-M Debug Halting Control and Status Register.
const DHCSR: u64 = 0xE000_EDF0;
/// `DBGKEY | C_HALT | C_DEBUGEN`.
const DHCSR_HALT: u32 = 0xA05F_0003;

enum State {
    Searching {
        next_try_us: u64,
        why: String,
    },
    Attached {
        rtt: Rtt,
        decoders: Vec<Option<Box<dyn Decoder>>>,
        restore: Vec<(usize, Mode)>,
    },
}

/// An RTT session. See the [module docs](self).
pub struct RttSession {
    config: SessionConfig,
    log: RttLog,
    clock: Arc<dyn Clock>,
    state: State,
    last_address: Option<u64>,
    triggers: Vec<Trigger>,
    halt_hook: Option<HaltHook>,
    idle_polls: u32,
    bytes: BTreeMap<(Direction, usize), u64>,
    full: BTreeMap<usize, (u64, u64)>,
    stats: SessionStats,
    taps: Vec<(usize, std::sync::mpsc::Sender<Vec<u8>>)>,
}

impl std::fmt::Debug for RttSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RttSession")
            .field("locate", &self.config.locate)
            .field("attached", &self.is_attached())
            .field("stats", &self.stats)
            .finish()
    }
}

/// Fastest poll interval, used while data flows.
pub const MIN_POLL: Duration = Duration::from_millis(1);
/// Slowest poll interval, reached after the channels have been idle a while.
pub const MAX_POLL: Duration = Duration::from_millis(20);

impl RttSession {
    /// A session writing into `log`.
    pub fn new(config: SessionConfig, log: RttLog) -> Self {
        Self {
            config,
            log,
            clock: Arc::new(SystemClock),
            state: State::Searching {
                next_try_us: 0,
                why: "not attached yet".into(),
            },
            last_address: None,
            triggers: Vec::new(),
            halt_hook: None,
            idle_polls: 0,
            bytes: BTreeMap::new(),
            full: BTreeMap::new(),
            stats: SessionStats::default(),
            taps: Vec::new(),
        }
    }

    /// Raw bytes of an up channel as they arrive, before decoding; for passing a channel
    /// through untouched, as the telnet server does. Dropping the receiver ends the tap.
    pub fn tap(&mut self, channel: usize) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.taps.push((channel, tx));
        rx
    }

    /// Uses another clock for host timestamps.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Halts the core with `hook` when a trigger asks, instead of writing the Cortex-M
    /// halt request to `DHCSR` through memory access.
    pub fn with_halt_hook(mut self, hook: HaltHook) -> Self {
        self.halt_hook = Some(hook);
        self
    }

    /// Adds a trigger.
    pub fn add_trigger(&mut self, trigger: Trigger) {
        self.triggers.push(trigger);
    }

    /// The triggers, in the order they were added.
    pub fn triggers(&self) -> &[Trigger] {
        &self.triggers
    }

    /// The log the session writes to.
    pub fn log(&self) -> &RttLog {
        &self.log
    }

    /// The configuration.
    pub fn config(&self) -> &SessionConfig {
        &self.config
    }

    /// Counters.
    pub fn stats(&self) -> &SessionStats {
        &self.stats
    }

    /// Whether the control block is attached.
    pub fn is_attached(&self) -> bool {
        matches!(self.state, State::Attached { .. })
    }

    /// The attached control block, for asynchronous callers that poll it themselves.
    pub fn rtt_mut(&mut self) -> Option<&mut Rtt> {
        match &mut self.state {
            State::Attached { rtt, .. } => Some(rtt),
            State::Searching { .. } => None,
        }
    }

    /// Whether it is time to try attaching again.
    pub fn should_try_attach(&self) -> bool {
        match &self.state {
            State::Searching { next_try_us, .. } => self.clock.now_us() >= *next_try_us,
            State::Attached { .. } => false,
        }
    }

    /// The last address the control block was found at, which is tried first after a
    /// reset.
    pub fn last_address(&self) -> Option<u64> {
        self.last_address
    }

    /// Every configured channel with its counters.
    pub fn channels(&self) -> Vec<ChannelStatus> {
        let State::Attached { rtt, decoders, .. } = &self.state else {
            return Vec::new();
        };
        rtt.up_channels()
            .iter()
            .chain(rtt.down_channels())
            .filter(|c| c.is_configured())
            .map(|c| ChannelStatus {
                direction: c.direction,
                index: c.index,
                name: c.name.clone(),
                size: c.size,
                buffer: c.buffer,
                mode: c.mode,
                format: match c.direction {
                    Direction::Up => decoders
                        .get(c.index)
                        .and_then(Option::as_ref)
                        .map(|d| d.format()),
                    Direction::Down => None,
                },
                bytes: self
                    .bytes
                    .get(&(c.direction, c.index))
                    .copied()
                    .unwrap_or(0),
                full: match c.direction {
                    Direction::Up => self.full.get(&c.index).map_or(0, |f| f.0),
                    Direction::Down => 0,
                },
            })
            .collect()
    }

    fn now(&self) -> u64 {
        self.clock.now_us()
    }

    fn event(&self, kind: Kind, text: impl Into<String>) -> Record {
        let mut r = Record::new(kind, self.now(), text);
        r.source.clone_from(&self.config.source);
        r
    }

    /// Drops a marker on the timeline and returns its `seq`.
    pub fn mark(&self, text: &str) -> u64 {
        self.log.push(self.event(Kind::Marker, text))
    }

    /// Attaches to a control block that the caller found and parsed itself.
    pub fn attach_rtt(&mut self, rtt: Rtt) -> u64 {
        let mut decoders = Vec::new();
        let mut first_error = None;
        for c in rtt.up_channels() {
            if !c.is_configured() {
                decoders.push(None);
                continue;
            }
            let format = self
                .config
                .formats
                .get(&c.index)
                .copied()
                .unwrap_or(self.config.default_format);
            let ctx = DecoderContext {
                channel: c.index,
                name: c.name.as_deref(),
                firmware: self.config.firmware.as_deref(),
                line_format: self.config.line_format.clone(),
            };
            match decoder_for(format, &ctx) {
                Ok(d) => decoders.push(Some(d)),
                Err(e) => {
                    first_error.get_or_insert(format!("up channel {}: {e}", c.index));
                    decoders.push(decoder_for(Format::Hex, &ctx).ok());
                }
            }
            if let Some(name) = &c.name {
                self.log.set_channel_name(c.index as u8, name);
            }
        }
        let describe = |c: &crate::rtt::Channel| {
            json!({
                "index": c.index,
                "name": c.name,
                "size": c.size,
                "buffer": c.buffer,
                "mode": c.mode,
            })
        };
        let up: Vec<_> = rtt
            .up_channels()
            .iter()
            .filter(|c| c.is_configured())
            .map(describe)
            .collect();
        let down: Vec<_> = rtt
            .down_channels()
            .iter()
            .filter(|c| c.is_configured())
            .map(describe)
            .collect();
        let mut r = self.event(
            Kind::Event,
            format!(
                "RTT attached at {:#010x}: {} up and {} down channels",
                rtt.address(),
                up.len(),
                down.len()
            ),
        );
        r.value = Some(json!({ "address": rtt.address(), "up": up, "down": down }));
        let seq = self.log.push(r);
        if let Some(e) = first_error {
            self.log
                .push(self.event(Kind::Event, e).with_level(Level::Warn));
        }
        self.last_address = Some(rtt.address());
        self.stats.attaches += 1;
        self.state = State::Attached {
            rtt,
            decoders,
            restore: Vec::new(),
        };
        seq
    }

    fn try_attach<M: MemoryAccess + ?Sized>(&mut self, mem: &mut M) -> Result<(), RttError> {
        let address = match self.last_address {
            Some(a) if crate::locate::check(mem, a).is_ok() => a,
            _ => self.config.locate.find(mem)?,
        };
        let rtt = Rtt::attach(mem, address)?;
        self.attach_rtt(rtt);
        if let Some(mode) = self.config.up_mode {
            self.apply_mode(mem, mode)?;
        }
        Ok(())
    }

    fn apply_mode<M: MemoryAccess + ?Sized>(
        &mut self,
        mem: &mut M,
        mode: Mode,
    ) -> Result<(), RttError> {
        let State::Attached { rtt, restore, .. } = &mut self.state else {
            return Ok(());
        };
        let channels: Vec<usize> = rtt
            .up_channels()
            .iter()
            .filter(|c| c.is_configured() && c.mode != mode)
            .map(|c| c.index)
            .collect();
        for i in channels {
            let old = rtt.set_mode(mem, i, mode)?;
            if !restore.iter().any(|(c, _)| *c == i) {
                restore.push((i, old));
            }
        }
        Ok(())
    }

    /// Polls once over `mem`: attaches if needed, reads every up channel, decodes, logs and
    /// runs triggers. Losing the control block (reset, reflash, unplug) is not an error:
    /// the log gets a gap and the session searches again.
    pub fn poll<M: MemoryAccess + ?Sized>(&mut self, mem: &mut M) -> PollReport {
        if !self.is_attached() {
            if !self.should_try_attach() {
                return self.searching_report();
            }
            if let Err(e) = self.try_attach(mem) {
                self.search_again(e.to_string(), false);
                return self.searching_report();
            }
        }
        let result = match &mut self.state {
            State::Attached { rtt, .. } => rtt.poll(mem),
            State::Searching { .. } => unreachable!("attached above"),
        };
        let mut report = self.ingest(result);
        if report.fired.iter().any(|f| f.action == Action::Halt) {
            self.halt(mem);
        }
        report.next_poll = self.next_poll(report.bytes);
        report
    }

    fn halt<M: MemoryAccess + ?Sized>(&mut self, mem: &mut M) {
        let result = match &mut self.halt_hook {
            Some(hook) => hook(),
            None => mem.write_u32(DHCSR, DHCSR_HALT).map_err(|e| e.to_string()),
        };
        let text = match result {
            Ok(()) => "core halted by trigger".to_owned(),
            Err(e) => format!("trigger could not halt the core: {e}"),
        };
        self.log.push(self.event(Kind::Event, text));
    }

    fn searching_report(&self) -> PollReport {
        let why = match &self.state {
            State::Searching { why, .. } => Some(why.clone()),
            State::Attached { .. } => None,
        };
        PollReport {
            records: self.log.next_seq()..self.log.next_seq(),
            waiting_for: why,
            next_poll: MAX_POLL,
            ..PollReport::default()
        }
    }

    fn search_again(&mut self, why: String, was_attached: bool) {
        let delay = match self.config.locate {
            Locate::Address(_) => 20_000,
            Locate::Scan(_) => 250_000,
        };
        if was_attached {
            if let State::Attached { decoders, .. } = &mut self.state {
                let mut out = Vec::new();
                let now = self.clock.now_us();
                for (i, d) in decoders.iter_mut().enumerate() {
                    if let Some(d) = d {
                        let start = out.len();
                        d.flush(now, &mut out);
                        for r in &mut out[start..] {
                            r.channel = Some(i as u8);
                        }
                    }
                }
                self.log.push_all(out);
            }
            self.log.push(
                self.event(Kind::Gap, format!("RTT control block lost: {why}"))
                    .with_level(Level::Warn),
            );
        }
        self.state = State::Searching {
            next_try_us: self.now() + delay,
            why,
        };
    }

    fn next_poll(&mut self, bytes: usize) -> Duration {
        if bytes > 0 {
            self.idle_polls = 0;
            return MIN_POLL;
        }
        self.idle_polls = self.idle_polls.saturating_add(1);
        (MIN_POLL * self.idle_polls.min(20)).min(MAX_POLL)
    }

    /// Takes the outcome of a poll done by the caller and decodes, logs and triggers.
    pub fn ingest(&mut self, result: Result<PollOutput, RttError>) -> PollReport {
        self.stats.polls += 1;
        let now = self.now();
        let out = match result {
            Ok(out) => out,
            Err(e) => {
                let detached = e.is_transient() || matches!(e, RttError::Memory(_));
                if detached {
                    self.search_again(e.to_string(), true);
                }
                return self.searching_report();
            }
        };
        let State::Attached { decoders, .. } = &mut self.state else {
            return self.searching_report();
        };
        let mut records = Vec::new();
        let mut reinit = false;
        for e in &out.events {
            match e {
                RttEvent::Resync { .. } => reinit = true,
                RttEvent::Full {
                    channel,
                    mode,
                    used,
                    size,
                } => {
                    let entry = self.full.entry(*channel).or_insert((0, 0));
                    entry.0 += 1;
                    // At most one gap record per channel per second.
                    if now.saturating_sub(entry.1) >= 1_000_000 {
                        entry.1 = now;
                        let consequence = match mode {
                            Mode::NoBlockSkip => "the target drops writes that do not fit",
                            Mode::NoBlockTrim => "the target cuts writes that do not fit",
                            Mode::BlockIfFull => "the target waits for the host",
                        };
                        let mut r = Record::new(
                            Kind::Gap,
                            now,
                            format!(
                                "up channel {channel} was {}% full ({mode} mode: {consequence}); \
                                 a bigger buffer, faster polling or block mode avoids losing data",
                                u64::from(*used) * 100 / u64::from((*size).max(1))
                            ),
                        )
                        .on_channel(*channel as u8)
                        .with_level(Level::Warn);
                        r.value = Some(json!({ "full": entry.0 }));
                        records.push(r);
                    }
                }
            }
        }
        if reinit {
            self.stats.reinits += 1;
            for d in decoders.iter_mut().flatten() {
                d.reset();
            }
            records.push(
                Record::new(
                    Kind::Gap,
                    now,
                    "RTT re-initialized by the target (reset?): data in flight may be lost",
                )
                .with_level(Level::Warn),
            );
        }
        let mut bytes = 0;
        let mut with_data = vec![false; decoders.len()];
        if !self.taps.is_empty() {
            self.taps.retain(|(channel, tx)| {
                out.data
                    .iter()
                    .filter(|d| d.channel == *channel)
                    .all(|d| tx.send(d.bytes.clone()).is_ok())
            });
        }
        for d in &out.data {
            bytes += d.bytes.len();
            *self.bytes.entry((Direction::Up, d.channel)).or_default() += d.bytes.len() as u64;
            if let Some(Some(decoder)) = decoders.get_mut(d.channel) {
                let start = records.len();
                decoder.feed(&d.bytes, now, &mut records);
                for r in &mut records[start..] {
                    r.channel = Some(d.channel as u8);
                }
                with_data[d.channel] = true;
            }
        }
        for (i, decoder) in decoders.iter_mut().enumerate() {
            if let (Some(decoder), false) = (decoder, with_data[i]) {
                let start = records.len();
                decoder.idle(now, &mut records);
                for r in &mut records[start..] {
                    r.channel = Some(i as u8);
                }
            }
        }
        self.stats.bytes_up += bytes as u64;
        if let Some(source) = &self.config.source {
            for r in &mut records {
                r.source = Some(source.clone());
            }
        }
        let range = self.log.push_all(records);
        let fired = self.run_triggers(range.clone());
        PollReport {
            records: range.start..self.log.next_seq(),
            bytes,
            attached: true,
            fired,
            next_poll: MIN_POLL,
            waiting_for: None,
        }
    }

    fn run_triggers(&mut self, range: std::ops::Range<u64>) -> Vec<Fired> {
        if self.triggers.is_empty() || range.is_empty() {
            return Vec::new();
        }
        let new = self
            .log
            .read(range.start, None, crate::log::Limits::unlimited())
            .records;
        let ctx = Context {
            now_us: self.now(),
            start_us: 0,
        };
        let mut fired = Vec::new();
        for r in new.iter().filter(|r| r.seq < range.end) {
            for (i, t) in self.triggers.iter_mut().enumerate() {
                if (t.once && t.fired > 0) || !t.query.matches(r, &ctx) {
                    continue;
                }
                t.fired += 1;
                fired.push(Fired {
                    trigger: i,
                    action: t.action.clone(),
                    seq: r.seq,
                    text: r.text.clone(),
                });
            }
        }
        for f in &fired {
            let what = match f.action {
                Action::Marker => "marker",
                Action::Halt => "halt",
                Action::Stop { success: true } => "stop (matched)",
                Action::Stop { success: false } => "stop (failure)",
            };
            let mut r = self.event(
                Kind::Trigger,
                format!(
                    "trigger {} ({what}) on '{}' fired at #{}: {}",
                    f.trigger, self.triggers[f.trigger].query, f.seq, f.text
                ),
            );
            r.value = Some(json!({ "trigger": f.trigger, "seq": f.seq, "action": f.action }));
            self.log.push(r);
        }
        fired
    }

    /// Writes bytes to a down channel, waiting up to `timeout` for room, and logs what was
    /// sent. Returns how many bytes went out.
    pub fn send<M: MemoryAccess + ?Sized>(
        &mut self,
        mem: &mut M,
        channel: usize,
        data: &[u8],
        timeout: Duration,
    ) -> Result<usize, RttError> {
        let State::Attached { rtt, .. } = &mut self.state else {
            return Err(RttError::NotFound {
                searched: "nothing yet (RTT is not attached)".into(),
            });
        };
        let deadline = self.clock.now_us() + timeout.as_micros() as u64;
        let mut sent = 0;
        while sent < data.len() {
            let n = rtt.write(mem, channel, &data[sent..])?;
            sent += n;
            if sent == data.len() || self.clock.now_us() >= deadline {
                break;
            }
            if n == 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        *self.bytes.entry((Direction::Down, channel)).or_default() += sent as u64;
        self.stats.bytes_down += sent as u64;
        let text = String::from_utf8_lossy(&data[..sent])
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        let mut r = self.event(Kind::Sent, text).on_channel(channel as u8);
        if sent < data.len() {
            r.value = Some(json!({ "sent": sent, "requested": data.len() }));
            r.level = Some(Level::Warn);
        }
        self.log.push(r);
        Ok(sent)
    }

    /// Records that the target reset, as reported by the engine, so the gap shows even if
    /// the reset and the re-initialisation both happen between two polls.
    pub fn note_reset(&mut self, reason: &str) {
        self.log
            .push(self.event(Kind::Event, format!("target reset ({reason})")));
    }

    /// Flushes partial lines, restores channel modes and detaches.
    pub fn detach<M: MemoryAccess + ?Sized>(&mut self, mem: &mut M) {
        let now = self.now();
        if let State::Attached {
            rtt,
            decoders,
            restore,
        } = &mut self.state
        {
            let mut out = Vec::new();
            for (i, d) in decoders.iter_mut().enumerate() {
                if let Some(d) = d {
                    let start = out.len();
                    d.flush(now, &mut out);
                    for r in &mut out[start..] {
                        r.channel = Some(i as u8);
                    }
                }
            }
            for (channel, mode) in restore.drain(..) {
                // Best effort: the target may already be gone.
                let _ = rtt.set_mode(mem, channel, mode);
            }
            self.log.push_all(out);
            self.log.push(self.event(Kind::Event, "RTT detached"));
        }
        self.state = State::Searching {
            next_try_us: u64::MAX,
            why: "detached".into(),
        };
        self.log.flush();
    }
}
