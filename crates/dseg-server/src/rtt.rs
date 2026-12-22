//! RTT records and summaries as the API reports them.

use dseg_api::error::{ApiError, ApiResult};
use dseg_api::methods::core::{RttCondition, RttTail};
use dseg_api::methods::rtt::{RttActivity, RttChannelStats, RttEvent, RttLine, RttMessage};
use dseg_api::reply::ResourceRef;
use dseg_api::uri::ResourceUri;
use dseg_rtt::summary::{MessageSummary, Summary};
use dseg_rtt::{Limits, Query, Record};

use crate::session::Ses;

/// A record as the API reports it.
pub(crate) fn line(r: &Record) -> RttLine {
    RttLine {
        seq: r.seq,
        host_time_us: r.host_time_us,
        kind: r.kind.as_str().to_owned(),
        channel: r.channel,
        channel_seq: r.channel_seq,
        level: r.level.map(|l| l.as_str().to_owned()),
        module: r.module.clone(),
        text: r.text.clone(),
        target_time: r.target_time.clone(),
        terminal: r.terminal,
        partial: r.partial,
        data: r.data.clone(),
        value: r.value.clone(),
        location: r.location.clone(),
    }
}

/// Parses an RTT query, with a hint that shows the syntax.
pub(crate) fn query(text: &str) -> ApiResult<Query> {
    Query::parse(text).map_err(|e| {
        ApiError::invalid_params(format!("RTT query {text:?}: {}", e.0)).hint(
            "Terms are ANDed: level>=warn, ch:0, module:motor, /regex/i, \"a phrase\", since:-30s, last-fault anchors such as before:fault,2s, tail:20.",
        )
    })
}

/// Quotes a phrase for an RTT query.
fn phrase(text: &str) -> String {
    format!("\"{}\"", text.replace('"', " "))
}

/// The query an RTT stop condition means.
pub(crate) fn condition_query(c: &RttCondition) -> ApiResult<Query> {
    let mut terms = Vec::new();
    if let Some(q) = &c.query {
        terms.push(q.clone());
    }
    if let Some(ch) = c.channel {
        terms.push(format!("ch:{ch}"));
    }
    if let Some(text) = &c.contains {
        terms.push(phrase(text));
    }
    if let Some(re) = &c.regex {
        terms.push(format!("/{}/", re.replace('/', "\\/")));
    }
    if let Some(level) = &c.level {
        terms.push(format!("level>={level}"));
    }
    if terms.is_empty() {
        return Err(ApiError::invalid_params(
            "an rtt stop condition needs at least one of match, regex, level, channel or query",
        ));
    }
    query(&terms.join(" "))
}

/// The last `n` RTT lines of a session, if there are any.
pub(crate) fn tail(ses: &Ses, n: usize) -> Option<RttTail> {
    if n == 0 || ses.rtt_log.is_empty() {
        return None;
    }
    let q = Query::parse(&format!("-kind:gap tail:{n}")).ok()?;
    let result = ses.rtt_log.query(&q, Limits::default());
    if result.records.is_empty() {
        return None;
    }
    let first = result.records.first().map_or(0, |r| r.seq);
    Some(RttTail {
        lines: result.records.iter().map(line).collect(),
        more: (first > 0).then(|| ResourceRef {
            uri: ResourceUri::Rtt {
                session: ses.handle,
                cursor: Some(first.saturating_sub(200)),
                channel: None,
            }
            .to_string(),
            description: "The RTT lines before these.".into(),
            size: None,
        }),
    })
}

fn message(m: &MessageSummary) -> RttMessage {
    RttMessage {
        template: m.template.clone(),
        example: m.example.clone(),
        level: m.level.map(|l| l.as_str().to_owned()),
        count: m.count as u64,
        first_at: m.first_at.clone(),
        first_seq: m.first_seq,
    }
}

/// A log summary as the API reports it.
pub(crate) fn activity(s: &Summary, cursor: u64) -> RttActivity {
    RttActivity {
        headline: s.headline.clone(),
        duration_s: s.duration_s,
        records: s.records as u64,
        channels: s
            .channels
            .iter()
            .map(|c| RttChannelStats {
                channel: c.channel,
                name: c.name.clone(),
                records: c.records as u64,
                rate_per_s: (c.rate_per_s * 100.0).round() / 100.0,
                by_level: c
                    .by_level
                    .iter()
                    .map(|(l, n)| (l.as_str().to_owned(), *n as u64))
                    .collect(),
                last: c.last.clone(),
            })
            .collect(),
        events: s
            .events
            .iter()
            .map(|e| RttEvent {
                seq: e.seq,
                at: e.at.clone(),
                kind: e.kind.as_str().to_owned(),
                text: e.text.clone(),
            })
            .collect(),
        changes: s.changes.iter().map(|c| c.sentence.clone()).collect(),
        top_problems: s.top_problems.iter().map(message).collect(),
        new_messages: s.new_messages.iter().map(message).collect(),
        cursor,
    }
}
