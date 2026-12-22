//! rtt.*.

use std::time::Duration;

use dseg_api::api::Ctx;
use dseg_api::error::{ApiError, ApiResult, ErrorKind};
use dseg_api::methods::rtt::{
    RttActivity, RttLines, RttQuery, RttRead, RttSend, RttSent, RttSummary,
};
use dseg_api::reply::{Next, Reply};
use dseg_rtt::Limits;
use dseg_rtt::summary::{SummaryOptions, summarize};
use serde_json::json;

use super::sid;
use crate::convert::unhex;
use crate::rtt::{activity, line, query as parse_query};
use crate::session::Ses;
use crate::shared::Shared;
use crate::symbolic::blocking;

/// Longest rtt.read may wait for lines.
const MAX_WAIT_MS: u32 = 60_000;

fn lines_summary(lines: &RttLines, what: &str) -> String {
    if lines.lines.is_empty() {
        return format!("No {what}.");
    }
    let first = lines.lines.first().map_or(0, |l| l.seq);
    let last = lines.lines.last().map_or(0, |l| l.seq);
    let problems = lines
        .lines
        .iter()
        .filter(|l| matches!(l.level.as_deref(), Some("warn" | "error")))
        .count();
    let count = match lines.total {
        Some(total) if total as usize > lines.lines.len() => {
            format!("{} of {total}", lines.lines.len())
        }
        _ => lines.lines.len().to_string(),
    };
    let mut s = format!("{count} {what} (seq {first} to {last})");
    if problems > 0 {
        s.push_str(&format!(", {problems} warnings or errors"));
    }
    if lines.missed > 0 {
        s.push_str(&format!(
            "; {} older lines were dropped before the cursor",
            lines.missed
        ));
    }
    if lines.total.is_some() {
        // rtt.query: say on which side the lines left out are.
        if lines.more_after {
            s.push_str("; more follow");
        } else if lines.more {
            s.push_str("; earlier ones were left out");
        }
    } else if lines.more {
        s.push_str("; more follow");
    }
    s.push('.');
    s
}

/// Waits until RTT capture is not running, as an error with what to do.
fn capture_off(ses: &Ses) -> ApiError {
    ApiError::new(
        ErrorKind::Unsupported,
        format!("RTT capture is not running on {}", ses.handle),
    )
    .hint("RTT starts when a session opens or an image is loaded; reload the image with session.load_image to restart it.")
}

pub(crate) async fn read(shared: Shared, _ctx: Ctx, p: RttRead) -> ApiResult<Reply<RttLines>> {
    let ses = shared.session(p.session)?;
    let mut filter = p.filter.clone().unwrap_or_default();
    if let Some(ch) = p.channel {
        filter = format!("{filter} ch:{ch}");
    }
    let filter = filter.trim().to_owned();
    let limits = Limits {
        max_records: p.max_lines.clamp(1, 1000) as usize,
        max_bytes: p.max_bytes.clamp(256, 64 * 1024) as usize,
    };
    let q = if filter.is_empty() {
        None
    } else {
        Some(parse_query(&filter)?)
    };
    if q.as_ref().is_some_and(|q| !q.is_streamable()) {
        return Err(ApiError::invalid_params(
            "rtt.read's filter cannot use time-window terms (since, until, last, before, after, around, tail); use rtt.query for those",
        ));
    }
    let log = ses.rtt_log.clone();
    let lines = match p.cursor {
        Some(cursor) => {
            let mut page = log.read(cursor, q.as_ref(), limits);
            if page.records.is_empty() && p.wait_ms > 0 {
                let wait = Duration::from_millis(u64::from(p.wait_ms.min(MAX_WAIT_MS)));
                let waiting = log.clone();
                let wq = q.clone().unwrap_or_else(dseg_rtt::Query::all);
                blocking(move || Ok(waiting.wait_for(cursor, &wq, wait))).await?;
                page = log.read(cursor, q.as_ref(), limits);
            }
            RttLines {
                lines: page.records.iter().map(line).collect(),
                next_cursor: page.next_cursor,
                more: page.more,
                more_after: false,
                total: None,
                missed: page.missed,
            }
        }
        None => {
            // The most recent lines.
            let next = log.next_seq();
            let text = format!("{filter} seq<{next} tail:{}", limits.max_records);
            let result = log.query(&parse_query(text.trim())?, limits);
            RttLines {
                lines: result.records.iter().map(line).collect(),
                next_cursor: next,
                more: false,
                more_after: false,
                total: Some(result.total as u64),
                missed: 0,
            }
        }
    };
    let mut summary = lines_summary(&lines, "RTT lines");
    if lines.lines.is_empty()
        && let Some(status) = ses.rtt_status()
        && !status.attached
    {
        summary = match status.waiting_for {
            Some(w) => format!("No RTT lines yet: capture is waiting for {w}."),
            None => "No RTT lines yet: the control block has not been found.".to_owned(),
        };
    } else if lines.lines.is_empty() && ses.with_rtt(|_| ()).is_none() {
        summary = format!("No RTT lines: {}.", capture_off(&ses).message);
    }
    let next_cursor = lines.next_cursor;
    let mut params = json!({"session": sid(&ses), "cursor": next_cursor, "wait_ms": 5000});
    if let Some(f) = &p.filter {
        params["filter"] = json!(f);
    }
    if let Some(ch) = p.channel {
        params["channel"] = json!(ch);
    }
    Ok(Reply::new(summary, lines)
        .with_state(ses.state())
        .next(Next::new("rtt.read", params, "Read the lines that follow.")))
}

pub(crate) async fn query(shared: Shared, _ctx: Ctx, p: RttQuery) -> ApiResult<Reply<RttLines>> {
    let ses = shared.session(p.session)?;
    let q = parse_query(&p.query)?;
    let limits = Limits {
        max_records: p.limit.clamp(1, 500) as usize,
        max_bytes: p.max_bytes.clamp(256, 64 * 1024) as usize,
    };
    let result = ses.rtt_log.query_from(&q, limits, p.cursor);
    let next_cursor = match result.records.last() {
        Some(last) if result.more_after => last.seq + 1,
        _ => ses.rtt_log.next_seq(),
    };
    let lines = RttLines {
        lines: result.records.iter().map(line).collect(),
        next_cursor,
        more: result.truncated,
        more_after: result.more_after,
        total: Some(result.total as u64),
        missed: 0,
    };
    let summary = lines_summary(&lines, "matching RTT lines");
    let mut reply = Reply::new(summary, lines).with_state(ses.state());
    if result.more_after {
        reply = reply.next(Next::new(
            "rtt.query",
            json!({"session": sid(&ses), "query": p.query, "cursor": next_cursor}),
            "Read the next page of matches.",
        ));
    }
    Ok(reply)
}

pub(crate) async fn send(shared: Shared, _ctx: Ctx, p: RttSend) -> ApiResult<Reply<RttSent>> {
    let ses = shared.session(p.session)?;
    let mut data = match (&p.text, &p.hex) {
        (Some(t), None) => t.as_bytes().to_vec(),
        (None, Some(h)) => unhex(h)?,
        _ => return Err(super::one_of("rtt.send", "text", "hex")),
    };
    if p.text.is_some() && p.newline {
        data.push(b'\n');
    }
    let len = data.len();
    let channel = usize::from(p.channel);
    let service_ses = ses.clone();
    let sent = blocking(move || {
        service_ses
            .with_rtt(|s| s.send(channel, &data, Duration::from_secs(2)))
            .ok_or_else(|| capture_off(&service_ses))?
            .map_err(|e| {
                ApiError::new(
                    ErrorKind::Unsupported,
                    format!("RTT send on down channel {channel}: {e}"),
                )
                .hint("session.status lists the target's down channels.")
            })
    })
    .await?;
    let dropped = (len - sent.min(len)) as u32;
    let summary = if dropped == 0 {
        format!("Sent {sent} bytes on down channel {}.", p.channel)
    } else {
        format!(
            "Sent {sent} of {len} bytes on down channel {}; the target's buffer was full, so {dropped} were dropped.",
            p.channel
        )
    };
    let cursor = ses.rtt_log.next_seq();
    Ok(Reply::new(
        summary,
        RttSent {
            bytes: sent as u32,
            dropped,
        },
    )
    .with_state(ses.state())
    .next(Next::new(
        "rtt.read",
        json!({"session": sid(&ses), "cursor": cursor, "wait_ms": 2000}),
        "Read the target's answer.",
    )))
}

pub(crate) async fn summary(
    shared: Shared,
    _ctx: Ctx,
    p: RttSummary,
) -> ApiResult<Reply<RttActivity>> {
    let ses = shared.session(p.session)?;
    let options = SummaryOptions::default();
    let s = match &p.since {
        Some(since) => {
            let q = parse_query(&format!("since:{since}"))?;
            let records = ses.rtt_log.query(&q, Limits::unlimited()).records;
            summarize(&records, &ses.rtt_log.channel_names(), &options)
        }
        None => ses.rtt_log.summary(&options),
    };
    let cursor = ses.rtt_log.next_seq();
    let data = activity(&s, cursor);
    let summary = if data.headline.is_empty() {
        format!("{} RTT records.", data.records)
    } else {
        data.headline.clone()
    };
    let mut reply = Reply::new(summary, data).with_state(ses.state());
    if let Some(first_seq) = reply.data.top_problems.first().map(|p| p.first_seq) {
        reply = reply.next(Next::new(
            "rtt.query",
            json!({"session": sid(&ses), "query": format!("seq>={first_seq} limit:20")}),
            "Read the lines around the first problem.",
        ));
    }
    Ok(reply)
}
