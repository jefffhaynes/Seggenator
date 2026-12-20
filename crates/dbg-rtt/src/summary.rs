//! Summaries for agents and people in a hurry: rates by level, what changed and when, and
//! which messages are new, instead of ten thousand lines.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::record::{Kind, Level, Record, local_time_short, utc_time};

/// What a summary looks at.
#[derive(Clone, Debug)]
pub struct SummaryOptions {
    /// Width of the windows compared on each side of a possible change, in seconds.
    pub window_s: u64,
    /// Most changes reported.
    pub max_changes: usize,
    /// Most message templates reported in each list.
    pub max_messages: usize,
}

impl Default for SummaryOptions {
    fn default() -> Self {
        Self {
            window_s: 5,
            max_changes: 5,
            max_messages: 5,
        }
    }
}

/// A summary of a log.
#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    /// One or two plain sentences.
    pub headline: String,
    /// Host time of the first record (RFC 3339 UTC).
    pub from: Option<String>,
    /// Host time of the last record (RFC 3339 UTC).
    pub to: Option<String>,
    /// Seconds between them.
    pub duration_s: f64,
    /// Records in all.
    pub records: usize,
    /// Per-channel counts and rates.
    pub channels: Vec<ChannelSummary>,
    /// Gaps, resets, markers and triggers, oldest first, at most 20.
    pub events: Vec<EventSummary>,
    /// Points where a level's rate stepped up or down, biggest first.
    pub changes: Vec<Change>,
    /// The most frequent warning and error messages, with numbers masked.
    pub top_problems: Vec<MessageSummary>,
    /// Messages first seen in the last quarter of the log.
    pub new_messages: Vec<MessageSummary>,
}

/// Counts for one channel.
#[derive(Clone, Debug, Serialize)]
pub struct ChannelSummary {
    /// Up-channel index.
    pub channel: u8,
    /// The channel's name, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Records on the channel.
    pub records: usize,
    /// Records per second over the whole log.
    pub rate_per_s: f64,
    /// Records by level, for records that have one.
    pub by_level: BTreeMap<Level, usize>,
    /// The last record's text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
}

/// A record on the timeline that is not data.
#[derive(Clone, Debug, Serialize)]
pub struct EventSummary {
    /// Its sequence number.
    pub seq: u64,
    /// Local time.
    pub at: String,
    /// Its kind.
    pub kind: Kind,
    /// Its text.
    pub text: String,
}

/// A step change in how often a level is logged.
#[derive(Clone, Debug, Serialize)]
pub struct Change {
    /// Local time of the step.
    pub at: String,
    /// Host time of the step, microseconds since the Unix epoch.
    pub at_us: u64,
    /// The level, or `None` for all records.
    pub level: Option<Level>,
    /// The channel, or `None` for all channels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    /// Rate before the step, per second.
    pub before_per_s: f64,
    /// Rate after the step, per second.
    pub after_per_s: f64,
    /// The change as a sentence.
    pub sentence: String,
}

/// A message, with numbers and hex masked so repeats group together.
#[derive(Clone, Debug, Serialize)]
pub struct MessageSummary {
    /// The message with numbers replaced by `#`.
    pub template: String,
    /// One real instance.
    pub example: String,
    /// The highest level it was logged at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    /// How many times it appeared.
    pub count: usize,
    /// When it first appeared (local time).
    pub first_at: String,
    /// Sequence number of its first appearance.
    pub first_seq: u64,
}

static NUMBERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b0[xX][0-9a-fA-F_]+|\b[0-9a-fA-F]{8,}\b|-?\b\d+(?:[.,_]\d+)*")
        .expect("valid regex")
});

static LEADING_TIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\[?\s*[0-9][0-9:.,]*\s*\]?\s+").expect("valid regex"));

/// Masks numbers and hex in a message so repeats group together, and drops a leading
/// timestamp.
pub fn template(text: &str) -> String {
    let body = LEADING_TIME.replace(text, "");
    NUMBERS.replace_all(&body, "#").into_owned()
}

fn rate_word(r: f64) -> String {
    if r == 0.0 {
        "0".into()
    } else if r < 1.0 {
        format!("{r:.1}")
    } else {
        format!("{r:.0}")
    }
}

fn level_name(level: Option<Level>) -> &'static str {
    match level {
        Some(Level::Error) => "error",
        Some(Level::Warn) => "warning",
        Some(Level::Info) => "info",
        Some(Level::Debug) => "debug",
        Some(Level::Trace) => "trace",
        None => "all",
    }
}

/// Finds step changes in a per-second count series. Returns (bucket index, before, after).
fn steps(counts: &[u32], window: usize) -> Vec<(usize, f64, f64)> {
    let n = counts.len();
    if n < 4 {
        return Vec::new();
    }
    let w = window.clamp(1, n / 2);
    let mut prefix = vec![0u64; n + 1];
    for i in 0..n {
        prefix[i + 1] = prefix[i] + u64::from(counts[i]);
    }
    let mean = |a: usize, b: usize| (prefix[b] - prefix[a]) as f64 / (b - a) as f64;
    let mut candidates: Vec<(usize, f64, f64, f64)> = Vec::new();
    for t in 1..n {
        let before_from = t.saturating_sub(w);
        let after_to = (t + w).min(n);
        if after_to - t < w.div_ceil(2) || t - before_from < w.div_ceil(2) {
            continue;
        }
        let before = mean(before_from, t);
        let after = mean(t, after_to);
        let diff = (after - before).abs();
        let (lo, hi) = if after > before {
            (before, after)
        } else {
            (after, before)
        };
        if diff >= 2.0 && hi >= 3.0 * lo + 1.0 {
            candidates.push((t, before, after, diff));
        }
    }
    // Keep the strongest step within each window.
    candidates.sort_by(|a, b| b.3.total_cmp(&a.3));
    let mut kept: Vec<(usize, f64, f64, f64)> = Vec::new();
    for c in candidates {
        if kept.iter().all(|k| k.0.abs_diff(c.0) > w) {
            kept.push(c);
        }
    }
    kept.into_iter().map(|(t, b, a, _)| (t, b, a)).collect()
}

/// Summarises records in timeline order.
pub fn summarize(
    records: &[Record],
    names: &BTreeMap<u8, String>,
    options: &SummaryOptions,
) -> Summary {
    let first = records.first().map(|r| r.host_time_us);
    let last = records.last().map(|r| r.host_time_us);
    let (t0, t1) = (first.unwrap_or(0), last.unwrap_or(0));
    let duration_s = (t1.saturating_sub(t0)) as f64 / 1e6;
    let span_s = duration_s.max(1.0);

    let mut channels: BTreeMap<u8, ChannelSummary> = BTreeMap::new();
    let mut events = Vec::new();
    let buckets = ((t1.saturating_sub(t0)) / 1_000_000 + 1) as usize;
    let mut series: BTreeMap<Option<Level>, Vec<u32>> = BTreeMap::new();
    let mut messages: HashMap<String, MessageSummary> = HashMap::new();
    let late = t0 + (t1.saturating_sub(t0)) * 3 / 4;

    for r in records {
        if !r.kind.is_data() {
            if events.len() < 20 && r.kind != Kind::Sent {
                events.push(EventSummary {
                    seq: r.seq,
                    at: local_time_short(r.host_time_us),
                    kind: r.kind,
                    text: r.text.clone(),
                });
            }
            continue;
        }
        let bucket = ((r.host_time_us.saturating_sub(t0)) / 1_000_000) as usize;
        series.entry(None).or_insert_with(|| vec![0; buckets])[bucket] += 1;
        if let Some(l) = r.level.filter(|l| *l >= Level::Warn) {
            series.entry(Some(l)).or_insert_with(|| vec![0; buckets])[bucket] += 1;
        }
        if let Some(ch) = r.channel {
            let c = channels.entry(ch).or_insert_with(|| ChannelSummary {
                channel: ch,
                name: names.get(&ch).cloned(),
                records: 0,
                rate_per_s: 0.0,
                by_level: BTreeMap::new(),
                last: None,
            });
            c.records += 1;
            if let Some(l) = r.level {
                *c.by_level.entry(l).or_default() += 1;
            }
            c.last = Some(r.text.clone());
        }
        if matches!(r.kind, Kind::Text | Kind::Defmt) || r.level.is_some() {
            let key = template(&r.text);
            let m = messages
                .entry(key.clone())
                .or_insert_with(|| MessageSummary {
                    template: key,
                    example: r.text.clone(),
                    level: r.level,
                    count: 0,
                    first_at: local_time_short(r.host_time_us),
                    first_seq: r.seq,
                });
            m.count += 1;
            if r.level > m.level {
                m.level = r.level;
                m.example = r.text.clone();
            }
        }
    }
    for c in channels.values_mut() {
        c.rate_per_s = (c.records as f64 / span_s * 10.0).round() / 10.0;
    }

    let mut changes = Vec::new();
    for (level, counts) in &series {
        for (t, before, after) in steps(counts, options.window_s as usize) {
            let bucket_start = t0 + t as u64 * 1_000_000;
            // A rise starts with its first record: report that instead of the bucket edge.
            let onset = (after > before)
                .then(|| {
                    let from = records.partition_point(|r| r.host_time_us < bucket_start);
                    records[from..]
                        .iter()
                        .find(|r| r.kind.is_data() && (level.is_none() || r.level == *level))
                        .map(|r| r.host_time_us)
                })
                .flatten();
            let at_us = onset.unwrap_or(bucket_start);
            let at = local_time_short(at_us);
            let what = match level {
                Some(l) => format!("{} lines", level_name(Some(*l))),
                None => "Total log rate".into(),
            };
            let sentence = format!(
                "{what} went from {} to {} per second at {at}",
                rate_word(before),
                rate_word(after)
            );
            let sentence = match level {
                Some(_) => capitalise(&sentence),
                None => sentence,
            };
            changes.push(Change {
                at,
                at_us,
                level: *level,
                channel: None,
                before_per_s: (before * 10.0).round() / 10.0,
                after_per_s: (after * 10.0).round() / 10.0,
                sentence,
            });
        }
    }
    // Problems first, then by size of the step.
    changes.sort_by(|a, b| {
        b.level.cmp(&a.level).then(
            (b.after_per_s - b.before_per_s)
                .abs()
                .total_cmp(&(a.after_per_s - a.before_per_s).abs()),
        )
    });
    changes.truncate(options.max_changes);

    let mut problems: Vec<MessageSummary> = messages
        .values()
        .filter(|m| m.level >= Some(Level::Warn))
        .cloned()
        .collect();
    problems.sort_by(|a, b| b.level.cmp(&a.level).then(b.count.cmp(&a.count)));
    problems.truncate(options.max_messages);

    let mut new_messages: Vec<MessageSummary> = if duration_s >= 4.0 {
        messages
            .values()
            .filter(|m| {
                records
                    .iter()
                    .find(|r| r.seq == m.first_seq)
                    .is_some_and(|r| r.host_time_us >= late)
            })
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    new_messages.sort_by(|a, b| b.level.cmp(&a.level).then(b.count.cmp(&a.count)));
    new_messages.truncate(options.max_messages);

    let headline = headline(
        records.len(),
        duration_s,
        &channels,
        &events,
        &changes,
        &problems,
    );
    Summary {
        headline,
        from: first.map(utc_time),
        to: last.map(utc_time),
        duration_s: (duration_s * 1000.0).round() / 1000.0,
        records: records.len(),
        channels: channels.into_values().collect(),
        events,
        changes,
        top_problems: problems,
        new_messages,
    }
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn headline(
    records: usize,
    duration_s: f64,
    channels: &BTreeMap<u8, ChannelSummary>,
    events: &[EventSummary],
    changes: &[Change],
    problems: &[MessageSummary],
) -> String {
    if records == 0 {
        return "No RTT data yet.".into();
    }
    let errors: usize = channels
        .values()
        .map(|c| c.by_level.get(&Level::Error).copied().unwrap_or(0))
        .sum();
    let warnings: usize = channels
        .values()
        .map(|c| c.by_level.get(&Level::Warn).copied().unwrap_or(0))
        .sum();
    let mut s = format!(
        "{records} records over {duration_s:.1} s on {} channel{}: {errors} error{}, {warnings} warning{}.",
        channels.len(),
        if channels.len() == 1 { "" } else { "s" },
        if errors == 1 { "" } else { "s" },
        if warnings == 1 { "" } else { "s" },
    );
    let resets = events.iter().filter(|e| e.kind == Kind::Gap).count();
    if resets > 0 {
        s.push_str(&format!(
            " {resets} gap{} in the data (resets or lost data).",
            if resets == 1 { "" } else { "s" }
        ));
    }
    if let Some(c) = changes.iter().find(|c| c.level >= Some(Level::Warn)) {
        s.push_str(&format!(" {}.", c.sentence));
    } else if let Some(p) = problems.first() {
        let times = match p.count {
            1 => "once".to_owned(),
            n => format!("{n} times"),
        };
        s.push_str(&format!(
            " Most frequent problem: \"{}\" ({times}).",
            p.example
        ));
    }
    s
}

impl Summary {
    /// The summary as text for a terminal.
    pub fn to_text(&self) -> String {
        let mut s = format!("{}\n", self.headline);
        if !self.channels.is_empty() {
            s.push_str("\nChannels\n");
            for c in &self.channels {
                let levels: Vec<String> = c
                    .by_level
                    .iter()
                    .rev()
                    .map(|(l, n)| format!("{n} {}", l.tag()))
                    .collect();
                s.push_str(&format!(
                    "  {:>2} {:<12} {:>7} records  {:>7.1}/s  {}\n",
                    c.channel,
                    c.name.as_deref().unwrap_or("-"),
                    c.records,
                    c.rate_per_s,
                    levels.join(", ")
                ));
            }
        }
        if !self.changes.is_empty() {
            s.push_str("\nChanges\n");
            for c in &self.changes {
                s.push_str(&format!("  {}\n", c.sentence));
            }
        }
        if !self.events.is_empty() {
            s.push_str("\nEvents\n");
            for e in &self.events {
                s.push_str(&format!(
                    "  {} #{:<6} {:<7} {}\n",
                    e.at, e.seq, e.kind, e.text
                ));
            }
        }
        for (title, list) in [
            ("Top problems", &self.top_problems),
            ("New in the last quarter", &self.new_messages),
        ] {
            if list.is_empty() {
                continue;
            }
            s.push_str(&format!("\n{title}\n"));
            for m in list {
                s.push_str(&format!(
                    "  {:>6}x {} {}  (first {} #{})\n",
                    m.count,
                    m.level.map_or("   ", Level::tag),
                    m.example,
                    m.first_at,
                    m.first_seq
                ));
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(seq: u64, t_us: u64, level: Level, text: &str) -> Record {
        let mut r = Record::new(Kind::Text, t_us, text)
            .on_channel(0)
            .with_level(level);
        r.seq = seq;
        r
    }

    #[test]
    fn templates_drop_leading_timestamps() {
        assert_eq!(
            template("[00:00:08.025,000] <err> i2c1: timeout, retry 4"),
            "<err> i2c1: timeout, retry #"
        );
        assert_eq!(template("12.5 boot"), "boot");
    }

    #[test]
    fn templates_mask_numbers() {
        assert_eq!(
            template("i2c1: timeout on 0x48 after 12.5 ms, retry 3"),
            "i2c1: timeout on # after # ms, retry #"
        );
    }

    #[test]
    fn finds_the_moment_errors_started() {
        // 20 s of a steady info line, then 40 errors per second from t = 20 s.
        let mut records = Vec::new();
        let mut seq = 0;
        for s in 0..30u64 {
            records.push(rec(seq, s * 1_000_000, Level::Info, &format!("tick {s}")));
            seq += 1;
            if s >= 20 {
                for k in 0..40 {
                    records.push(rec(
                        seq,
                        s * 1_000_000 + k * 20_000,
                        Level::Error,
                        &format!("i2c1: timeout on 0x48, retry {k}"),
                    ));
                    seq += 1;
                }
            }
        }
        let names = BTreeMap::from([(0, "Terminal".to_owned())]);
        let s = summarize(&records, &names, &SummaryOptions::default());
        let c = &s.changes[0];
        assert_eq!(c.level, Some(Level::Error));
        assert_eq!(c.at_us, 20_000_000);
        assert_eq!((c.before_per_s, c.after_per_s), (0.0, 40.0));
        assert!(
            c.sentence
                .starts_with("Error lines went from 0 to 40 per second at "),
            "{}",
            c.sentence
        );
        assert!(
            s.headline.contains("Error lines went from 0 to 40"),
            "{}",
            s.headline
        );
        assert_eq!(s.top_problems[0].count, 400);
        assert_eq!(s.top_problems[0].template, "i2c1: timeout on #, retry #");
        assert_eq!(s.channels[0].name.as_deref(), Some("Terminal"));
        assert_eq!(s.channels[0].by_level[&Level::Error], 400);
    }

    #[test]
    fn steady_logs_report_no_changes() {
        let records: Vec<Record> = (0..300)
            .map(|i| rec(i, i * 100_000, Level::Info, "steady"))
            .collect();
        let s = summarize(&records, &BTreeMap::new(), &SummaryOptions::default());
        assert!(s.changes.is_empty(), "{:?}", s.changes);
        assert!(s.new_messages.is_empty());
    }

    #[test]
    fn new_late_messages_are_listed() {
        let mut records: Vec<Record> = (0..100)
            .map(|i| rec(i, i * 100_000, Level::Info, "steady"))
            .collect();
        records.push(rec(100, 9_500_000, Level::Warn, "brownout at 3.01 V"));
        let s = summarize(&records, &BTreeMap::new(), &SummaryOptions::default());
        assert_eq!(s.new_messages.len(), 1);
        assert_eq!(s.new_messages[0].template, "brownout at # V");
    }

    #[test]
    fn empty_logs_say_so() {
        let s = summarize(&[], &BTreeMap::new(), &SummaryOptions::default());
        assert_eq!(s.headline, "No RTT data yet.");
        assert!(s.to_text().starts_with("No RTT data yet."));
    }
}
