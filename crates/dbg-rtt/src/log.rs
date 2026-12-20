//! The log: every record of a session, shared between the poller and any number of readers,
//! and written to disk as it arrives.
//!
//! Recordings are JSON Lines: a header object on the first line, then one [`Record`] per
//! line. They can be read back with [`Recording::load`] and searched with the same queries
//! as a live log.

use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::query::{Context, Keep, Query};
use crate::record::Record;
use crate::summary::{Summary, SummaryOptions, summarize};

/// Bounds on the size of one answer, so a reader never receives more than it can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Most records in one answer.
    pub max_records: usize,
    /// Most bytes of JSON in one answer, approximately.
    pub max_bytes: usize,
}

impl Default for Limits {
    /// 200 records or 4 KiB, whichever comes first.
    fn default() -> Self {
        Self {
            max_records: 200,
            max_bytes: 4096,
        }
    }
}

impl Limits {
    /// No bounds.
    pub fn unlimited() -> Self {
        Self {
            max_records: usize::MAX,
            max_bytes: usize::MAX,
        }
    }
}

/// One page of records read from a cursor.
#[derive(Clone, Debug, Serialize)]
pub struct Page {
    /// The records, oldest first.
    pub records: Vec<Record>,
    /// Pass this as the cursor of the next read.
    pub next_cursor: u64,
    /// Whether matching records remain after this page.
    pub more: bool,
    /// Records that were before the cursor's position but had already been dropped from
    /// memory to make room; non-zero means the reader fell behind.
    pub missed: u64,
}

/// The matches of a query.
#[derive(Clone, Debug, Serialize)]
pub struct QueryResult {
    /// Matching records, within the limits.
    pub records: Vec<Record>,
    /// How many records matched in all.
    pub total: usize,
    /// Whether the limits cut the answer short.
    pub truncated: bool,
    /// Whether matches newer than the last returned record were left out; continue from
    /// the last record's `seq + 1` with [`run_query_from`] to read them.
    pub more_after: bool,
}

/// First line of a recording file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Header {
    /// Format marker and version; always 1.
    pub dbg_rtt_recording: u32,
    /// When recording started, microseconds since the Unix epoch.
    pub started_us: u64,
    /// What the target was, for people reading the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

struct Recorder {
    path: PathBuf,
    out: BufWriter<File>,
    last_flush: Instant,
    error: Option<String>,
}

impl Recorder {
    fn write(&mut self, r: &Record) {
        if self.error.is_some() {
            return;
        }
        let result = serde_json::to_writer(&mut self.out, r)
            .map_err(io::Error::from)
            .and_then(|()| self.out.write_all(b"\n"));
        if let Err(e) = result {
            self.error = Some(format!("recording to {} failed: {e}", self.path.display()));
        }
    }

    fn flush(&mut self) {
        if let Err(e) = self.out.flush() {
            self.error
                .get_or_insert(format!("recording to {} failed: {e}", self.path.display()));
        }
        self.last_flush = Instant::now();
    }
}

struct State {
    records: VecDeque<Record>,
    next_seq: u64,
    channel_seq: BTreeMap<u8, u64>,
    capacity: usize,
    recorder: Option<Recorder>,
    channel_names: BTreeMap<u8, String>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

/// The shared, bounded log of one session. Cloning it gives another handle to the same
/// log, so the poller can append while readers, queries and waits run on other threads.
#[derive(Clone)]
pub struct RttLog {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for RttLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.lock();
        f.debug_struct("RttLog")
            .field("records", &s.records.len())
            .field("next_seq", &s.next_seq)
            .finish()
    }
}

impl Default for RttLog {
    fn default() -> Self {
        Self::new()
    }
}

/// Records kept in memory by default. Older ones stay in the recording on disk.
pub const DEFAULT_CAPACITY: usize = 500_000;

impl RttLog {
    /// An empty log that keeps the last [`DEFAULT_CAPACITY`] records in memory.
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_CAPACITY)
    }

    /// An empty log that keeps the last `capacity` records in memory.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    records: VecDeque::new(),
                    next_seq: 0,
                    channel_seq: BTreeMap::new(),
                    capacity: capacity.max(1),
                    recorder: None,
                    channel_names: BTreeMap::new(),
                }),
                changed: Condvar::new(),
            }),
        }
    }

    /// A log holding records loaded from a recording, for querying after the fact.
    pub fn from_records(records: Vec<Record>) -> Self {
        let log = Self::with_capacity(records.len().max(DEFAULT_CAPACITY));
        {
            let mut s = log.lock();
            s.next_seq = records.last().map_or(0, |r| r.seq + 1);
            for r in &records {
                if let (Some(c), Some(n)) = (r.channel, r.channel_seq) {
                    s.channel_seq.insert(c, n + 1);
                }
            }
            s.records = records.into();
        }
        log
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic while holding the lock leaves the records consistent, so keep going.
        self.shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Starts writing every new record to a JSON Lines file, after a header line.
    pub fn record_to(&self, path: impl AsRef<Path>, source: Option<String>) -> io::Result<()> {
        let path = path.as_ref().to_owned();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let mut out = BufWriter::new(File::create(&path)?);
        let header = Header {
            dbg_rtt_recording: 1,
            started_us: crate::clock::unix_micros(),
            source,
        };
        serde_json::to_writer(&mut out, &header)?;
        out.write_all(b"\n")?;
        out.flush()?;
        self.lock().recorder = Some(Recorder {
            path,
            out,
            last_flush: Instant::now(),
            error: None,
        });
        Ok(())
    }

    /// The recording file, if recording.
    pub fn recording_path(&self) -> Option<PathBuf> {
        self.lock().recorder.as_ref().map(|r| r.path.clone())
    }

    /// The first recording error, if writing to disk failed.
    pub fn recording_error(&self) -> Option<String> {
        self.lock().recorder.as_ref().and_then(|r| r.error.clone())
    }

    /// Flushes the recording to disk.
    pub fn flush(&self) {
        if let Some(r) = self.lock().recorder.as_mut() {
            r.flush();
        }
    }

    /// Remembers a channel's name, for summaries.
    pub fn set_channel_name(&self, channel: u8, name: impl Into<String>) {
        self.lock().channel_names.insert(channel, name.into());
    }

    /// Channel names given so far.
    pub fn channel_names(&self) -> BTreeMap<u8, String> {
        self.lock().channel_names.clone()
    }

    /// Appends one record, giving it its sequence numbers, and returns its `seq`.
    pub fn push(&self, record: Record) -> u64 {
        self.push_all(vec![record]).start
    }

    /// Appends records in order and returns the range of `seq` they were given.
    pub fn push_all(&self, records: Vec<Record>) -> std::ops::Range<u64> {
        let mut s = self.lock();
        let start = s.next_seq;
        for mut r in records {
            r.seq = s.next_seq;
            s.next_seq += 1;
            r.channel_seq = r.channel.map(|c| {
                let n = s.channel_seq.entry(c).or_insert(0);
                *n += 1;
                *n - 1
            });
            if let Some(rec) = s.recorder.as_mut() {
                rec.write(&r);
            }
            s.records.push_back(r);
        }
        while s.records.len() > s.capacity {
            s.records.pop_front();
        }
        let end = s.next_seq;
        if let Some(rec) = s.recorder.as_mut() {
            if rec.last_flush.elapsed() >= Duration::from_millis(200) {
                rec.flush();
            }
        }
        drop(s);
        self.shared.changed.notify_all();
        start..end
    }

    /// The `seq` the next record will get; a cursor at the end of the log.
    pub fn next_seq(&self) -> u64 {
        self.lock().next_seq
    }

    /// Number of records held in memory.
    pub fn len(&self) -> usize {
        self.lock().records.len()
    }

    /// Whether no records are held.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A copy of every record held in memory.
    pub fn records(&self) -> Vec<Record> {
        self.lock().records.iter().cloned().collect()
    }

    /// Reads records from `cursor` on that match `filter`, within `limits`.
    ///
    /// Only the per-record parts of the filter apply here (level, module, channel, text and
    /// so on); windows such as `before:fault` need [`query`](Self::query).
    pub fn read(&self, cursor: u64, filter: Option<&Query>, limits: Limits) -> Page {
        let s = self.lock();
        let first = s.records.front().map_or(s.next_seq, |r| r.seq);
        let missed = first.saturating_sub(cursor);
        let start = cursor.saturating_sub(first) as usize;
        let ctx = Context {
            now_us: crate::clock::unix_micros(),
            start_us: s.records.front().map_or(0, |r| r.host_time_us),
        };
        let mut page = Page {
            records: Vec::new(),
            next_cursor: cursor.max(first),
            more: false,
            missed,
        };
        let mut bytes = 0;
        for r in s.records.iter().skip(start) {
            if filter.is_some_and(|q| !q.matches(r, &ctx)) {
                page.next_cursor = r.seq + 1;
                continue;
            }
            let len = r.approx_json_len();
            if page.records.len() >= limits.max_records
                || (bytes + len > limits.max_bytes && !page.records.is_empty())
            {
                page.more = true;
                break;
            }
            bytes += len;
            page.next_cursor = r.seq + 1;
            page.records.push(r.clone());
        }
        page
    }

    /// Runs a query over the records held in memory. Relative times count back from now.
    pub fn query(&self, q: &Query, limits: Limits) -> QueryResult {
        self.query_from(q, limits, None)
    }

    /// Runs a query, keeping only matches at or after `cursor` when one is given; see
    /// [`run_query_from`].
    pub fn query_from(&self, q: &Query, limits: Limits, cursor: Option<u64>) -> QueryResult {
        let mut s = self.lock();
        let records = s.records.make_contiguous();
        let ctx = Context {
            now_us: crate::clock::unix_micros(),
            start_us: records.first().map_or(0, |r| r.host_time_us),
        };
        run_query_from(q, records, &ctx, limits, cursor)
    }

    /// Waits until a record at or after `cursor` matches `filter`, and returns it; `None`
    /// on timeout. This is how a caller blocks on "the next ERROR line" instead of polling.
    pub fn wait_for(&self, cursor: u64, filter: &Query, timeout: Duration) -> Option<Record> {
        let deadline = Instant::now() + timeout;
        let mut cursor = cursor;
        let mut s = self.lock();
        loop {
            let first = s.records.front().map_or(s.next_seq, |r| r.seq);
            let ctx = Context {
                now_us: crate::clock::unix_micros(),
                start_us: 0,
            };
            let start = cursor.saturating_sub(first) as usize;
            if let Some(r) = s
                .records
                .iter()
                .skip(start)
                .find(|r| filter.matches(r, &ctx))
            {
                return Some(r.clone());
            }
            cursor = s.next_seq;
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            s = self
                .shared
                .changed
                .wait_timeout(s, deadline - now)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    /// Summarises the records held in memory.
    pub fn summary(&self, options: &SummaryOptions) -> Summary {
        let mut s = self.lock();
        let names = s.channel_names.clone();
        let records = s.records.make_contiguous();
        summarize(records, &names, options)
    }
}

/// Runs a query over records and applies limits to the answer.
pub fn run_query(q: &Query, records: &[Record], ctx: &Context, limits: Limits) -> QueryResult {
    run_query_from(q, records, ctx, limits, None)
}

/// Runs a query like [`run_query`], keeping only matches at or after sequence number
/// `cursor` when one is given, so a long answer can be read page by page: pass the last
/// returned record's `seq + 1` as the next cursor. With a cursor the oldest matches are
/// kept; without one, [`Query::keep`] decides which fit: the oldest, the newest, or those
/// around an `around:` anchor.
pub fn run_query_from(
    q: &Query,
    records: &[Record],
    ctx: &Context,
    limits: Limits,
    cursor: Option<u64>,
) -> QueryResult {
    let total = q.count(records, ctx);
    let mut matches = q.run(records, ctx);
    let keep = match cursor {
        Some(c) => {
            matches.retain(|r| r.seq >= c);
            Keep::Oldest
        }
        None => q.keep(records),
    };
    let available = matches.len();
    let cost = |r: &Record| r.approx_json_len();
    let fits = |count: usize, bytes: usize, len: usize| {
        count < limits.max_records && (bytes + len <= limits.max_bytes || count == 0)
    };
    // The kept matches are matches[start..end], grown from a starting point within the
    // limits.
    let (mut start, mut end) = match keep {
        Keep::Oldest => (0, 0),
        Keep::Newest => (available, available),
        Keep::Around(seq) => {
            let at = matches.partition_point(|r| r.seq < seq);
            (at, at)
        }
    };
    let mut bytes = 0;
    loop {
        let count = end - start;
        let grow_end = end < available && fits(count, bytes, cost(matches[end]));
        let grow_start = start > 0 && fits(count, bytes, cost(matches[start - 1]));
        let take_end = match keep {
            Keep::Oldest => grow_end,
            Keep::Newest => !grow_start && grow_end,
            // Alternate, starting with the anchor itself, so it stays in the middle.
            Keep::Around(_) => grow_end && (!grow_start || count.is_multiple_of(2)),
        };
        if take_end {
            bytes += cost(matches[end]);
            end += 1;
        } else if grow_start && keep != Keep::Oldest {
            start -= 1;
            bytes += cost(matches[start]);
        } else {
            break;
        }
    }
    let records: Vec<Record> = matches[start..end].iter().map(|r| (*r).clone()).collect();
    QueryResult {
        truncated: records.len() < total,
        more_after: end < available,
        total,
        records,
    }
}

/// A recording read back from disk.
#[derive(Clone, Debug, Default)]
pub struct Recording {
    /// The header line, if the file had one.
    pub header: Option<Header>,
    /// The records, in order.
    pub records: Vec<Record>,
    /// Lines that could not be read (for example the last line of a recording that was cut
    /// off mid-write).
    pub skipped_lines: usize,
}

impl Recording {
    /// Reads a recording file.
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let file = File::open(path.as_ref())?;
        Self::read(BufReader::new(file))
    }

    /// Reads a recording from any reader.
    pub fn read(reader: impl BufRead) -> io::Result<Self> {
        let mut rec = Recording::default();
        for (i, line) in reader.lines().enumerate() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if i == 0 {
                if let Ok(h) = serde_json::from_str::<Header>(&line) {
                    if h.dbg_rtt_recording > 0 {
                        rec.header = Some(h);
                        continue;
                    }
                }
            }
            match serde_json::from_str::<Record>(&line) {
                Ok(r) => rec.records.push(r),
                Err(_) => rec.skipped_lines += 1,
            }
        }
        Ok(rec)
    }

    /// Channel names, taken from the attach events in the recording.
    pub fn channel_names(&self) -> BTreeMap<u8, String> {
        let mut names = BTreeMap::new();
        for r in &self.records {
            let Some(channels) = r
                .value
                .as_ref()
                .and_then(|v| v.get("up"))
                .and_then(|v| v.as_array())
            else {
                continue;
            };
            for c in channels {
                if let (Some(i), Some(name)) = (
                    c.get("index").and_then(serde_json::Value::as_u64),
                    c.get("name").and_then(serde_json::Value::as_str),
                ) {
                    names.insert(i as u8, name.to_owned());
                }
            }
        }
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{Kind, Level};
    use std::thread;

    fn line(ch: u8, t: u64, text: &str) -> Record {
        Record::new(Kind::Text, t, text).on_channel(ch)
    }

    #[test]
    fn long_answers_center_on_their_anchor_and_page_forward() {
        let log = RttLog::new();
        // One line every 10 ms for ten seconds.
        log.push_all(
            (0..1000)
                .map(|i| line(0, i * 10_000, &format!("line {i:04}")))
                .collect(),
        );
        let small = Limits {
            max_records: 9,
            max_bytes: usize::MAX,
        };
        let seqs = |r: &QueryResult| r.records.iter().map(|r| r.seq).collect::<Vec<_>>();

        // 2 s either side of line 700 is 401 lines; the answer keeps those nearest it.
        let around = log.query(&Query::parse("around:seq=700,2s").unwrap(), small);
        assert_eq!(seqs(&around), (696..=704).collect::<Vec<_>>());
        assert_eq!(around.total, 401);
        assert!(around.truncated && around.more_after);

        // before: keeps the newest, the lines just before the anchor.
        let before = log.query(&Query::parse("before:seq=700,1s").unwrap(), small);
        assert_eq!(seqs(&before), (692..=700).collect::<Vec<_>>());

        // A cursor pages forward through every match, oldest first.
        let q = Query::parse("/line 0[0-2]/").unwrap();
        let mut cursor = None;
        let mut seen = Vec::new();
        loop {
            let page = log.query_from(&q, small, cursor);
            assert_eq!(page.total, 300);
            seen.extend(seqs(&page));
            if !page.more_after {
                break;
            }
            cursor = Some(page.records.last().unwrap().seq + 1);
        }
        assert_eq!(seen, (0..300).collect::<Vec<_>>());
    }

    #[test]
    fn sequence_numbers_cover_every_channel_and_event() {
        let log = RttLog::new();
        let range = log.push_all(vec![
            line(0, 1, "a"),
            line(1, 2, "b"),
            Record::new(Kind::Gap, 3, "reset"),
            line(0, 4, "c"),
        ]);
        assert_eq!(range, 0..4);
        let r = log.records();
        assert_eq!(r.iter().map(|r| r.seq).collect::<Vec<_>>(), [0, 1, 2, 3]);
        assert_eq!(
            r.iter().map(|r| r.channel_seq).collect::<Vec<_>>(),
            [Some(0), Some(0), None, Some(1)]
        );
    }

    #[test]
    fn reads_resume_from_a_cursor_without_gaps_or_repeats() {
        let log = RttLog::new();
        for i in 0..10 {
            log.push(line(0, i, &format!("line {i}")));
        }
        let limits = Limits {
            max_records: 4,
            max_bytes: usize::MAX,
        };
        let mut cursor = 0;
        let mut seen = Vec::new();
        loop {
            let page = log.read(cursor, None, limits);
            seen.extend(page.records.iter().map(|r| r.seq));
            cursor = page.next_cursor;
            if !page.more {
                break;
            }
        }
        assert_eq!(seen, (0..10).collect::<Vec<_>>());
        assert_eq!(cursor, 10);
        assert!(log.read(cursor, None, limits).records.is_empty());
    }

    #[test]
    fn byte_limits_and_filters_bound_answers() {
        let log = RttLog::new();
        for i in 0..100 {
            let mut r = line(0, i, &"x".repeat(100));
            if i % 10 == 0 {
                r.level = Some(Level::Error);
            }
            log.push(r);
        }
        let page = log.read(0, None, Limits::default());
        assert!(page.more);
        assert!(page.records.len() < 40, "{}", page.records.len());
        let errors = Query::parse("level:error").unwrap();
        let page = log.read(0, Some(&errors), Limits::unlimited());
        assert_eq!(page.records.len(), 10);
        assert_eq!(
            page.next_cursor, 100,
            "filtered-out records still advance the cursor"
        );
    }

    #[test]
    fn slow_readers_learn_what_they_missed() {
        let log = RttLog::with_capacity(5);
        for i in 0..20 {
            log.push(line(0, i, "x"));
        }
        let page = log.read(3, None, Limits::unlimited());
        assert_eq!(page.missed, 12);
        assert_eq!(page.records.first().map(|r| r.seq), Some(15));
    }

    #[test]
    fn waits_wake_on_matching_records() {
        let log = RttLog::new();
        let writer = log.clone();
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            writer.push(line(0, 1, "all good"));
            writer.push(line(0, 2, "ERROR: bus fault").with_level(Level::Error));
        });
        let q = Query::parse("level:error").unwrap();
        let hit = log.wait_for(0, &q, Duration::from_secs(5)).unwrap();
        assert_eq!(hit.text, "ERROR: bus fault");
        handle.join().unwrap();
        let none = log.wait_for(log.next_seq(), &q, Duration::from_millis(10));
        assert!(none.is_none());
    }

    #[test]
    fn query_answers_keep_the_tail_within_budget() {
        let log = RttLog::new();
        for i in 0..50 {
            log.push(line(0, i, &format!("line {i}")));
        }
        let q = Query::parse("tail:20").unwrap();
        let limits = Limits {
            max_records: 5,
            max_bytes: usize::MAX,
        };
        let res = log.query(&q, limits);
        assert_eq!(res.total, 50);
        assert!(res.truncated);
        assert_eq!(
            res.records.iter().map(|r| r.seq).collect::<Vec<_>>(),
            [45, 46, 47, 48, 49]
        );
    }

    #[test]
    fn recordings_round_trip_and_survive_a_torn_last_line() {
        let dir = std::env::temp_dir().join(format!("dbg-rtt-test-{}", std::process::id()));
        let path = dir.join("rec.jsonl");
        let log = RttLog::new();
        log.record_to(&path, Some("sim".into())).unwrap();
        let mut attach = Record::new(Kind::Event, 0, "attached");
        attach.value = Some(serde_json::json!({"up": [{"index": 0, "name": "Terminal"}]}));
        log.push(attach);
        log.push(line(0, 5, "hello").with_level(Level::Info));
        log.flush();
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("{\"seq\":2,\"host_ti");
        let rec = Recording::read(text.as_bytes()).unwrap();
        assert_eq!(rec.header.as_ref().unwrap().source.as_deref(), Some("sim"));
        assert_eq!(rec.records.len(), 2);
        assert_eq!(rec.records[1].text, "hello");
        assert_eq!(rec.skipped_lines, 1);
        assert_eq!(
            rec.channel_names().get(&0).map(String::as_str),
            Some("Terminal")
        );
        let back = RttLog::from_records(rec.records);
        assert_eq!(back.next_seq(), 2);
        std::fs::remove_dir_all(dir).ok();
    }
}
