//! One query language for the CLI, the app and agents.
//!
//! A query is a list of terms separated by spaces; a record must match all of them. A term
//! starting with `-` or `!` is negated. `or` (or `|`) between terms matches either of them,
//! and binds tighter than the spaces: `ch:0 level:error or /timeout/` is channel 0 and
//! either an error or a timeout.
//!
//! | Term | Matches |
//! |------|---------|
//! | `level>=warn`, `level:error`, `level:warn,error` | Records at those levels (also `lvl`, and `<`, `<=`, `>`, `=`) |
//! | `module:motor`, `mod:i2c*` | Records from matching modules; `*` is a wildcard, commas list several |
//! | `ch:1`, `channel:0,2` | Records on those channels |
//! | `term:1` | Records on that SEGGER virtual terminal |
//! | `kind:gap,marker` | Records of those kinds: text, defmt, binary, cbor, sent, marker, gap, trigger, event |
//! | `/timeout|nack/i` or `re:timeout` | Records whose text matches the regular expression (`i` ignores case) |
//! | `word` or `"a phrase"` | Records whose text or module contains it, ignoring case |
//! | `since:-10s`, `until:-2s`, `last:30s` | Records in a time range relative to now (the end of a recording) |
//! | `since:02:31:00`, `since:2026-12-20T02:31:00Z`, `since:+12.5s` | Absolute local time, RFC 3339, or relative to the first record |
//! | `seq>=1200`, `from:1200` | Records from that sequence number on (also `seq<`, `seq:10..20`) |
//! | `before:fault,2s`, `after:reset,500ms`, `around:/panic/,1s` | Records within a window of an anchor |
//! | `limit:50`, `tail:20` | Keep the first 50 or the last 20 matches |
//!
//! Anchors for `before`, `after` and `around` are `fault` (text mentioning a fault, panic,
//! assert or hard fault), `reset` (resets and RTT re-initialisations), `gap`, `marker`,
//! `trigger`, `sent`, `error` (any error-level record), `seq=N`, or `/regex/`. Prefix one
//! with `last-` to use only its last occurrence, as in `before:last-fault,2s`. The window
//! defaults to 2 seconds.

use std::fmt;

use chrono::{Local, NaiveDateTime, NaiveTime, TimeZone};
use regex::{Regex, RegexBuilder};

use crate::record::{Kind, Level, Record};

/// A query that does not parse, with a message that shows the syntax.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryError(pub String);

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for QueryError {}

const SYNTAX: &str = "terms: level>=warn, module:NAME, ch:N, term:N, kind:gap, /regex/, \
    word, \"phrase\", since:-10s, until:TIME, last:30s, seq>=N, before:fault,2s, \
    after:reset, around:/re/,1s, limit:N, tail:N; prefix a term with - to negate it and \
    put 'or' between terms to match either";

fn err(msg: impl Into<String>) -> QueryError {
    QueryError(format!("{}. Query {SYNTAX}", msg.into()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmp {
    Lt,
    Le,
    Eq,
    Ge,
    Gt,
}

impl Cmp {
    fn test<T: Ord>(self, a: T, b: T) -> bool {
        match self {
            Cmp::Lt => a < b,
            Cmp::Le => a <= b,
            Cmp::Eq => a == b,
            Cmp::Ge => a >= b,
            Cmp::Gt => a > b,
        }
    }
}

/// A point in time as written in a query, resolved when the query runs.
#[derive(Clone, Debug, PartialEq)]
enum TimeSpec {
    /// Microseconds before the reference time ("now").
    Ago(u64),
    /// Microseconds after the first record.
    FromStart(u64),
    /// An absolute host time.
    At(u64),
    /// A local time of day, on the date of the reference time.
    TimeOfDay(NaiveTime),
}

#[derive(Clone, Debug)]
enum Anchor {
    Fault,
    Reset,
    Kind(Kind),
    Error,
    Seq(u64),
    Regex(Regex),
}

impl Anchor {
    fn matches(&self, r: &Record) -> bool {
        match self {
            Anchor::Fault => fault_regex().is_match(&r.text),
            Anchor::Reset => {
                matches!(r.kind, Kind::Gap | Kind::Event) && reset_regex().is_match(&r.text)
            }
            Anchor::Kind(k) => r.kind == *k,
            Anchor::Error => r.level == Some(Level::Error),
            Anchor::Seq(n) => r.seq == *n,
            Anchor::Regex(re) => re.is_match(&r.text),
        }
    }
}

fn fault_regex() -> &'static Regex {
    static RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(
            r"(?i)\b(hard ?fault|fault|panic(ked)?|assert(ion)?( failed)?|abort(ed)?|exception)\b",
        )
        .expect("valid regex")
    });
    &RE
}

fn reset_regex() -> &'static Regex {
    static RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)reset|re-?initiali[sz]ed|reboot|control block (lost|gone)")
            .expect("valid regex")
    });
    &RE
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Before,
    After,
    Around,
}

#[derive(Clone, Debug)]
enum Term {
    Not(Box<Term>),
    Any(Vec<Term>),
    Level(Cmp, Level),
    Levels(Vec<Level>),
    Module(Vec<Regex>),
    Channel(Vec<u8>),
    Terminal(Vec<u8>),
    Kind(Vec<Kind>),
    Regex(Regex),
    Contains(String),
    Since(TimeSpec),
    Until(TimeSpec),
    Seq(Cmp, u64),
    SeqRange(u64, u64),
    Window {
        side: Side,
        anchor: Anchor,
        last_only: bool,
        window_us: u64,
    },
}

/// A parsed query. See the [module docs](self) for the syntax.
#[derive(Clone, Debug, Default)]
pub struct Query {
    terms: Vec<Term>,
    /// Keep at most this many matches, from the start.
    pub limit: Option<usize>,
    /// Keep at most this many matches, from the end.
    pub tail: Option<usize>,
    text: String,
}

impl fmt::Display for Query {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// Which matches an answer keeps when not all of them fit in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    /// The oldest: plain queries and `after:` windows.
    Oldest,
    /// The newest: `tail:` and `before:` windows.
    Newest,
    /// Those nearest this sequence number, the first anchor of an `around:` window.
    Around(u64),
}

/// Time reference for running a query.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    /// "Now", for relative times: the wall clock for a live log, the last record for a
    /// recording.
    pub now_us: u64,
    /// Time of the first record, for `+12.5s` times.
    pub start_us: u64,
}

impl Context {
    /// A context for a set of records: "now" is the last record and the start is the first.
    pub fn of(records: &[Record]) -> Self {
        Self {
            now_us: records.last().map_or(0, |r| r.host_time_us),
            start_us: records.first().map_or(0, |r| r.host_time_us),
        }
    }
}

/// Parses a duration such as `10s`, `250ms`, `1.5m`, `2h` or `100us` into microseconds. A
/// bare number is seconds.
pub fn parse_duration(s: &str) -> Option<u64> {
    let s = s.trim();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let value: f64 = num.parse().ok()?;
    let scale = match unit {
        "" | "s" | "sec" => 1e6,
        "ms" => 1e3,
        "us" | "µs" => 1.0,
        "m" | "min" => 60e6,
        "h" => 3600e6,
        _ => return None,
    };
    let us = value * scale;
    (us.is_finite() && us >= 0.0).then_some(us.round() as u64)
}

fn parse_time(s: &str) -> Result<TimeSpec, QueryError> {
    if let Some(d) = s.strip_prefix('-') {
        return parse_duration(d)
            .map(TimeSpec::Ago)
            .ok_or_else(|| err(format!("'{s}' is not a duration such as -10s")));
    }
    if let Some(d) = s.strip_prefix('+') {
        return parse_duration(d)
            .map(TimeSpec::FromStart)
            .ok_or_else(|| err(format!("'{s}' is not a duration such as +12.5s")));
    }
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(s) {
        return Ok(TimeSpec::At(t.timestamp_micros().max(0) as u64));
    }
    for f in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(t) = NaiveDateTime::parse_from_str(s, f) {
            if let Some(local) = Local.from_local_datetime(&t).earliest() {
                return Ok(TimeSpec::At(local.timestamp_micros().max(0) as u64));
            }
        }
    }
    for f in ["%H:%M:%S%.f", "%H:%M"] {
        if let Ok(t) = NaiveTime::parse_from_str(s, f) {
            return Ok(TimeSpec::TimeOfDay(t));
        }
    }
    // A bare duration reads as "that long ago".
    parse_duration(s)
        .map(TimeSpec::Ago)
        .ok_or_else(|| err(format!("'{s}' is not a time")))
}

impl TimeSpec {
    fn resolve(&self, ctx: &Context) -> u64 {
        match self {
            TimeSpec::Ago(d) => ctx.now_us.saturating_sub(*d),
            TimeSpec::FromStart(d) => ctx.start_us + d,
            TimeSpec::At(t) => *t,
            TimeSpec::TimeOfDay(t) => {
                let date = chrono::DateTime::from_timestamp_micros(ctx.now_us as i64)
                    .map(|d| d.with_timezone(&Local).date_naive())
                    .unwrap_or_default();
                Local
                    .from_local_datetime(&date.and_time(*t))
                    .earliest()
                    .map_or(0, |d| d.timestamp_micros().max(0) as u64)
            }
        }
    }
}

/// Splits a query into tokens, keeping quoted phrases and `/regex/flags` whole.
fn tokenize(s: &str) -> Result<Vec<String>, QueryError> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        let mut token = String::new();
        while i < chars.len() && !chars[i].is_whitespace() {
            let c = chars[i];
            if c == '"' {
                i += 1;
                let start = i;
                while i < chars.len() && chars[i] != '"' {
                    i += 1;
                }
                if i == chars.len() {
                    return Err(err("a quote is not closed"));
                }
                token.extend(&chars[start..i]);
                token.insert(0, '\u{1}');
                i += 1;
            } else if c == '/'
                && (token.is_empty()
                    || token.ends_with(':')
                    || token.ends_with("last-")
                    || token == "-"
                    || token == "!")
            {
                token.push('/');
                i += 1;
                while i < chars.len() && chars[i] != '/' {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        if chars[i + 1] != '/' {
                            token.push('\\');
                        }
                        token.push(chars[i + 1]);
                        i += 2;
                        continue;
                    }
                    token.push(chars[i]);
                    i += 1;
                }
                if i == chars.len() {
                    return Err(err("a /regex/ is not closed"));
                }
                token.push('/');
                i += 1;
            } else {
                token.push(c);
                i += 1;
            }
        }
        tokens.push(token);
    }
    Ok(tokens)
}

fn regex_term(body: &str) -> Result<Regex, QueryError> {
    // body is "/pattern/flags"
    let inner = &body[1..];
    let end = inner
        .rfind('/')
        .ok_or_else(|| err("a /regex/ is not closed"))?;
    let (pattern, flags) = (&inner[..end], &inner[end + 1..]);
    let mut b = RegexBuilder::new(pattern);
    for f in flags.chars() {
        match f {
            'i' => {
                b.case_insensitive(true);
            }
            _ => {
                return Err(err(format!(
                    "unknown regex flag '{f}'; only i is supported"
                )));
            }
        }
    }
    b.build()
        .map_err(|e| err(format!("bad regular expression /{pattern}/: {e}")))
}

fn glob(pattern: &str) -> Result<Regex, QueryError> {
    let escaped = regex::escape(pattern).replace(r"\*", ".*");
    RegexBuilder::new(&format!("^{escaped}$"))
        .case_insensitive(true)
        .build()
        .map_err(|e| err(e.to_string()))
}

fn numbers<T: std::str::FromStr>(list: &str, what: &str) -> Result<Vec<T>, QueryError> {
    list.split(',')
        .map(|n| {
            n.trim()
                .parse()
                .map_err(|_| err(format!("'{n}' is not a {what}")))
        })
        .collect()
}

fn parse_anchor(s: &str) -> Result<(Anchor, bool), QueryError> {
    let (s, last_only) = match s.strip_prefix("last-") {
        Some(rest) => (rest, true),
        None => (s, false),
    };
    let anchor = if s.starts_with('/') {
        Anchor::Regex(regex_term(s)?)
    } else if let Some(n) = s.strip_prefix("seq=") {
        Anchor::Seq(
            n.parse()
                .map_err(|_| err(format!("'{n}' is not a sequence number")))?,
        )
    } else {
        match s {
            "fault" | "crash" | "panic" => Anchor::Fault,
            "reset" | "reboot" => Anchor::Reset,
            "error" | "err" => Anchor::Error,
            other => Anchor::Kind(other.parse().map_err(|_| {
                err(format!(
                    "unknown anchor '{other}': use fault, reset, gap, marker, trigger, sent, \
                     error, seq=N or /regex/"
                ))
            })?),
        }
    };
    Ok((anchor, last_only))
}

fn split_cmp(token: &str, key: &str) -> Option<(Cmp, String)> {
    let rest = token.strip_prefix(key)?;
    for (op, cmp) in [
        (">=", Cmp::Ge),
        ("<=", Cmp::Le),
        (">", Cmp::Gt),
        ("<", Cmp::Lt),
        ("=", Cmp::Eq),
        (":", Cmp::Eq),
    ] {
        if let Some(v) = rest.strip_prefix(op) {
            return Some((cmp, v.to_owned()));
        }
    }
    None
}

fn parse_term(token: &str) -> Result<Option<Term>, QueryError> {
    if let Some(phrase) = token.strip_prefix('\u{1}') {
        return Ok(Some(Term::Contains(phrase.to_lowercase())));
    }
    if token.starts_with('/') {
        return Ok(Some(Term::Regex(regex_term(token)?)));
    }
    for key in ["level", "lvl"] {
        if let Some((cmp, v)) = split_cmp(token, key) {
            if cmp == Cmp::Eq && v.contains(',') {
                return Ok(Some(Term::Levels(
                    v.split(',')
                        .map(|l| l.parse().map_err(|e: String| err(e)))
                        .collect::<Result<_, _>>()?,
                )));
            }
            return Ok(Some(Term::Level(
                cmp,
                v.parse().map_err(|e: String| err(e))?,
            )));
        }
    }
    if let Some((cmp, v)) = split_cmp(token, "seq") {
        let number = |n: &str| {
            n.parse::<u64>()
                .map_err(|_| err(format!("'{n}' is not a sequence number")))
        };
        if let (Cmp::Eq, Some((a, b))) = (cmp, v.split_once("..")) {
            return Ok(Some(Term::SeqRange(number(a)?, number(b)?)));
        }
        return Ok(Some(Term::Seq(cmp, number(&v)?)));
    }
    let Some((key, value)) = token.split_once(':') else {
        return Ok(Some(Term::Contains(token.to_lowercase())));
    };
    Ok(Some(match key {
        "module" | "mod" | "tag" => {
            Term::Module(value.split(',').map(glob).collect::<Result<_, _>>()?)
        }
        "ch" | "channel" => Term::Channel(numbers(value, "channel number")?),
        "term" | "terminal" => Term::Terminal(numbers(value, "terminal number")?),
        "kind" => Term::Kind(
            value
                .split(',')
                .map(|k| k.parse().map_err(|e: String| err(e)))
                .collect::<Result<_, _>>()?,
        ),
        "re" | "regex" => Term::Regex(regex_term(&format!("/{value}/"))?),
        "since" => Term::Since(parse_time(value)?),
        "until" => Term::Until(parse_time(value)?),
        "last" => {
            Term::Since(TimeSpec::Ago(parse_duration(value).ok_or_else(|| {
                err(format!("'{value}' is not a duration such as 30s"))
            })?))
        }
        "from" => Term::Seq(
            Cmp::Ge,
            value
                .parse()
                .map_err(|_| err(format!("'{value}' is not a sequence number")))?,
        ),
        "before" | "after" | "around" => {
            let side = match key {
                "before" => Side::Before,
                "after" => Side::After,
                _ => Side::Around,
            };
            let (anchor_text, window) = match value.rsplit_once(',') {
                Some((a, w)) if parse_duration(w).is_some() => (a, parse_duration(w)),
                _ => (value, None),
            };
            let (anchor, last_only) = parse_anchor(anchor_text)?;
            Term::Window {
                side,
                anchor,
                last_only,
                window_us: window.unwrap_or(2_000_000),
            }
        }
        "limit" | "head" | "tail" => return Ok(None),
        // A colon inside an ordinary word, such as an address or a time, is text.
        _ if !key.chars().all(|c| c.is_ascii_alphabetic()) => Term::Contains(token.to_lowercase()),
        _ => return Err(err(format!("unknown term '{token}'"))),
    }))
}

impl Query {
    /// A query that matches everything.
    pub fn all() -> Self {
        Self::default()
    }

    /// Parses a query.
    pub fn parse(text: &str) -> Result<Self, QueryError> {
        let mut q = Query {
            text: text.trim().to_owned(),
            ..Query::default()
        };
        let mut or_next = false;
        for token in tokenize(text)? {
            if token.eq_ignore_ascii_case("or") || token == "|" {
                if or_next || q.terms.is_empty() {
                    return Err(err(
                        "'or' needs a term on each side, as in level>=warn or kind:gap",
                    ));
                }
                or_next = true;
                continue;
            }
            let (negated, body) = match token.strip_prefix(['-', '!']) {
                Some(rest) if !rest.is_empty() => (true, rest.to_owned()),
                _ => (false, token.clone()),
            };
            if let Some((key, value)) = body.split_once(':') {
                if matches!(key, "limit" | "head" | "tail") {
                    let n = value
                        .parse()
                        .map_err(|_| err(format!("'{value}' is not a count")))?;
                    if or_next {
                        return Err(err(format!("'{key}:' cannot be part of an 'or'")));
                    }
                    if key == "tail" {
                        q.tail = Some(n);
                    } else {
                        q.limit = Some(n);
                    }
                    continue;
                }
            }
            let terms: Vec<Term> = parse_term(&body)?.into_iter().collect();
            for t in terms {
                let t = if negated { Term::Not(Box::new(t)) } else { t };
                if !std::mem::take(&mut or_next) {
                    q.terms.push(t);
                    continue;
                }
                let windowed = |t: &Term| match t {
                    Term::Not(inner) => matches!(**inner, Term::Window { .. }),
                    t => matches!(t, Term::Window { .. }),
                };
                let previous = q.terms.pop().expect("'or' follows a term");
                if windowed(&t) || windowed(&previous) {
                    return Err(err("around:, before: and after: cannot be part of an 'or'"));
                }
                q.terms.push(match previous {
                    Term::Any(mut either) => {
                        either.push(t);
                        Term::Any(either)
                    }
                    previous => Term::Any(vec![previous, t]),
                });
            }
        }
        if or_next {
            return Err(err(
                "'or' needs a term on each side, as in level>=warn or kind:gap",
            ));
        }
        Ok(q)
    }

    /// Whether the query is empty (matches everything, with no limit).
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.limit.is_none() && self.tail.is_none()
    }

    /// Whether the query can be checked one record at a time, with no time context: it has
    /// no relative times and no windows. Such queries serve as live filters and triggers.
    pub fn is_streamable(&self) -> bool {
        fn ok(t: &Term) -> bool {
            match t {
                Term::Not(inner) => ok(inner),
                Term::Any(either) => either.iter().all(ok),
                Term::Since(TimeSpec::At(_)) | Term::Until(TimeSpec::At(_)) => true,
                Term::Since(_) | Term::Until(_) | Term::Window { .. } => false,
                _ => true,
            }
        }
        self.terms.iter().all(ok)
    }

    /// Whether one record matches, ignoring windows and resolving times against `ctx`.
    pub fn matches(&self, r: &Record, ctx: &Context) -> bool {
        self.terms.iter().all(|t| eval(t, r, ctx, None))
    }

    /// Runs the query over records in timeline order and returns the matches, after
    /// `limit` and `tail`.
    pub fn run<'r>(&self, records: &'r [Record], ctx: &Context) -> Vec<&'r Record> {
        let windows = self.windows(records);
        let mut out: Vec<&Record> = records
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                self.terms
                    .iter()
                    .enumerate()
                    .all(|(ti, t)| eval(t, r, ctx, windows.get(&ti).map(|w| (w, *i))))
            })
            .map(|(_, r)| r)
            .collect();
        if let Some(n) = self.limit {
            out.truncate(n);
        }
        if let Some(n) = self.tail {
            let skip = out.len().saturating_sub(n);
            out.drain(..skip);
        }
        out
    }

    /// Which matches to keep when not all fit in an answer: around the first anchor of
    /// an `around:` window, the newest for `tail:` and `before:`, else the oldest.
    pub fn keep(&self, records: &[Record]) -> Keep {
        if self.tail.is_some() {
            return Keep::Newest;
        }
        for t in &self.terms {
            if let Term::Window {
                side,
                anchor,
                last_only,
                ..
            } = t
            {
                let mut anchors = records.iter().filter(|r| anchor.matches(r));
                let seq = if *last_only {
                    anchors.next_back().map(|r| r.seq)
                } else {
                    anchors.next().map(|r| r.seq)
                };
                match (side, seq) {
                    (Side::Around, Some(seq)) => return Keep::Around(seq),
                    (Side::Before, _) => return Keep::Newest,
                    _ => {}
                }
            }
        }
        Keep::Oldest
    }

    /// The same query without `limit` and `tail`.
    pub fn unlimited(&self) -> Query {
        Query {
            limit: None,
            tail: None,
            ..self.clone()
        }
    }

    /// Number of matches before `limit` and `tail`.
    pub fn count(&self, records: &[Record], ctx: &Context) -> usize {
        self.unlimited().run(records, ctx).len()
    }

    /// For each window term, the time ranges it covers.
    fn windows(&self, records: &[Record]) -> std::collections::HashMap<usize, Vec<(u64, u64)>> {
        let mut map = std::collections::HashMap::new();
        for (ti, t) in self.terms.iter().enumerate() {
            let inner = match t {
                Term::Not(inner) => inner.as_ref(),
                t => t,
            };
            if let Term::Window {
                side,
                anchor,
                last_only,
                window_us,
            } = inner
            {
                let mut times: Vec<u64> = records
                    .iter()
                    .filter(|r| anchor.matches(r))
                    .map(|r| r.host_time_us)
                    .collect();
                if *last_only {
                    times = times.last().copied().into_iter().collect();
                }
                let ranges = times
                    .into_iter()
                    .map(|t| match side {
                        Side::Before => (t.saturating_sub(*window_us), t),
                        Side::After => (t, t + window_us),
                        Side::Around => (t.saturating_sub(*window_us), t + window_us),
                    })
                    .collect();
                map.insert(ti, ranges);
            }
        }
        map
    }
}

fn eval(t: &Term, r: &Record, ctx: &Context, window: Option<(&Vec<(u64, u64)>, usize)>) -> bool {
    match t {
        Term::Not(inner) => !eval(inner, r, ctx, window),
        Term::Any(either) => either.iter().any(|t| eval(t, r, ctx, None)),
        Term::Level(cmp, level) => r.level.is_some_and(|l| cmp.test(l, *level)),
        Term::Levels(levels) => r.level.is_some_and(|l| levels.contains(&l)),
        Term::Module(globs) => r
            .module
            .as_deref()
            .is_some_and(|m| globs.iter().any(|g| g.is_match(m))),
        Term::Channel(list) => r.channel.is_some_and(|c| list.contains(&c)),
        Term::Terminal(list) => list.contains(&r.terminal.unwrap_or(0)),
        Term::Kind(kinds) => kinds.contains(&r.kind),
        Term::Regex(re) => re.is_match(&r.text),
        Term::Contains(s) => {
            r.text.to_lowercase().contains(s)
                || r.module
                    .as_deref()
                    .is_some_and(|m| m.to_lowercase().contains(s))
        }
        Term::Since(t) => r.host_time_us >= t.resolve(ctx),
        Term::Until(t) => r.host_time_us <= t.resolve(ctx),
        Term::Seq(cmp, n) => cmp.test(r.seq, *n),
        Term::SeqRange(a, b) => (*a..=*b).contains(&r.seq),
        Term::Window { .. } => window.is_none_or(|(ranges, _)| {
            ranges
                .iter()
                .any(|(a, b)| (*a..=*b).contains(&r.host_time_us))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(seq: u64, t_ms: u64, level: Option<Level>, module: Option<&str>, text: &str) -> Record {
        let mut r = Record::new(Kind::Text, t_ms * 1000, text).on_channel(0);
        r.seq = seq;
        r.level = level;
        r.module = module.map(str::to_owned);
        r
    }

    fn log() -> Vec<Record> {
        use Level::*;
        let mut v = vec![
            rec(0, 0, Some(Info), Some("app"), "boot v1.2"),
            rec(1, 1000, Some(Info), Some("motor"), "rpm=1200"),
            rec(2, 5000, Some(Warn), Some("i2c1"), "slow ack from 0x48"),
            rec(3, 7000, Some(Error), Some("i2c1"), "timeout on 0x48"),
            rec(4, 8500, Some(Error), Some("i2c2"), "NACK on 0x50"),
            rec(5, 9000, Some(Error), None, "HardFault at 0x0800_1234"),
        ];
        let mut gap = Record::new(Kind::Gap, 9_100_000, "RTT re-initialized (target reset?)");
        gap.seq = 6;
        v.push(gap);
        v.push(rec(7, 9_300, Some(Info), Some("app"), "boot v1.2"));
        v[1].channel = Some(1);
        v
    }

    fn run(q: &str) -> Vec<u64> {
        let records = log();
        let ctx = Context::of(&records);
        Query::parse(q)
            .unwrap()
            .run(&records, &ctx)
            .iter()
            .map(|r| r.seq)
            .collect()
    }

    #[test]
    fn filters_by_field() {
        assert_eq!(run("level>=warn"), [2, 3, 4, 5]);
        assert_eq!(run("level:warn,info"), [0, 1, 2, 7]);
        assert_eq!(run("lvl<info"), Vec::<u64>::new());
        assert_eq!(run("module:i2c*"), [2, 3, 4]);
        assert_eq!(run("-module:i2c* level>=warn"), [5]);
        assert_eq!(run("ch:1"), [1]);
        assert_eq!(run("kind:gap"), [6]);
        assert_eq!(run("seq>=6"), [6, 7]);
        assert_eq!(run("seq:2..4"), [2, 3, 4]);
        assert_eq!(run("from:7"), [7]);
    }

    #[test]
    fn matches_text() {
        assert_eq!(run("0x48"), [2, 3]);
        assert_eq!(run("\"on 0x\""), [3, 4]);
        assert_eq!(run("/nack|timeout/i"), [3, 4]);
        assert_eq!(run("re:^boot"), [0, 7]);
        assert_eq!(run("motor"), [1], "words match modules too");
        assert_eq!(run("/a\\/b/"), Vec::<u64>::new());
    }

    #[test]
    fn times_are_relative_to_the_end_or_the_start() {
        assert_eq!(run("last:1s"), [4, 5, 6, 7]);
        assert_eq!(run("since:-0.5s"), [5, 6, 7]);
        assert_eq!(run("until:+1s"), [0, 1]);
        assert_eq!(run("since:+5s until:+7s"), [2, 3]);
    }

    #[test]
    fn or_matches_either_side_and_binds_tighter_than_and() {
        let either = run("level:error or /boot/");
        let mut union = run("level:error");
        union.extend(run("/boot/"));
        union.sort_unstable();
        union.dedup();
        assert!(union.len() > run("level:error").len());
        assert_eq!(either, union);
        assert_eq!(
            run("ch:0 level:error | /boot/ | level:warn"),
            run("level>=warn or /boot/")
        );
        assert!(Query::parse("or level:error").is_err());
        assert!(Query::parse("level:error or").is_err());
        assert!(Query::parse("level:error or or /x/").is_err());
        assert!(Query::parse("level:error or around:fault,1s").is_err());
        assert!(
            Query::parse("level:error or kind:gap")
                .unwrap()
                .is_streamable()
        );
    }

    #[test]
    fn windows_find_what_led_up_to_an_event() {
        assert_eq!(run("before:fault,2s"), [3, 4, 5]);
        assert_eq!(run("before:fault,2s level:error -/fault/i"), [3, 4]);
        assert_eq!(run("after:reset,1s"), [6, 7]);
        assert_eq!(run("around:seq=2,1s"), [2]);
        assert_eq!(run("before:last-/boot/,100ms"), [7]);
        assert_eq!(run("before:/hard fault|hardfault/i,0s"), [5]);
    }

    #[test]
    fn limits_apply_after_matching() {
        assert_eq!(run("level>=info limit:2"), [0, 1]);
        assert_eq!(run("level>=info tail:2"), [5, 7]);
        let records = log();
        let q = Query::parse("level>=info tail:2").unwrap();
        assert_eq!(q.count(&records, &Context::of(&records)), 7);
    }

    #[test]
    fn bad_queries_explain_the_syntax() {
        for q in [
            "level>=loud",
            "colour:red",
            "/unclosed",
            "\"open",
            "before:nothing",
            "limit:x",
            "/(/",
        ] {
            let e = Query::parse(q).unwrap_err().0;
            assert!(e.contains("Query terms:"), "{q}: {e}");
        }
    }

    #[test]
    fn streamable_queries_have_no_time_context() {
        assert!(Query::parse("level>=error /ERR/").unwrap().is_streamable());
        assert!(!Query::parse("last:10s").unwrap().is_streamable());
        assert!(!Query::parse("before:fault").unwrap().is_streamable());
    }

    #[test]
    fn durations_parse() {
        assert_eq!(parse_duration("1.5s"), Some(1_500_000));
        assert_eq!(parse_duration("250ms"), Some(250_000));
        assert_eq!(parse_duration("2m"), Some(120_000_000));
        assert_eq!(parse_duration("7"), Some(7_000_000));
        assert_eq!(parse_duration("7 parsecs"), None);
    }
}
