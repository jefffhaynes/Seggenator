//! The journal: every call and every target event, for record.query and for people
//! reviewing what an agent did.

use std::collections::VecDeque;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use dseg_api::handle::SessionHandle;
use dseg_api::methods::record::{RecordEntry, RecordQuery};
use dseg_api::tier::Tier;
use serde_json::{Map, Value};

use crate::events::now_us;

/// Entries kept in memory.
const KEEP: usize = 10_000;

/// Longest string kept in a journaled parameter.
const MAX_PARAM_TEXT: usize = 96;

pub(crate) struct Journal {
    entries: Mutex<VecDeque<RecordEntry>>,
    next: Mutex<u64>,
    file: Mutex<Option<std::fs::File>>,
}

/// Parameters as journaled: `_meta` removed and long strings shortened.
fn trim(params: &Value) -> Value {
    match params {
        Value::String(s) if s.len() > MAX_PARAM_TEXT => {
            let cut: String = s.chars().take(MAX_PARAM_TEXT).collect();
            Value::String(format!("{cut}... ({} characters)", s.chars().count()))
        }
        Value::Array(items) if items.len() > 32 => {
            let mut kept: Vec<Value> = items.iter().take(32).map(trim).collect();
            kept.push(Value::String(format!("... {} more", items.len() - 32)));
            Value::Array(kept)
        }
        Value::Array(items) => Value::Array(items.iter().map(trim).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(k, _)| k.as_str() != "_meta")
                .map(|(k, v)| (k.clone(), trim(v)))
                .collect::<Map<_, _>>(),
        ),
        other => other.clone(),
    }
}

/// `"-10m"`, `"-30s"`, `"-2h"` or `"10m"` as microseconds back from now.
fn parse_since(text: &str) -> Option<u64> {
    let t = text.trim().trim_start_matches('-');
    let (number, unit) = t.split_at(t.find(|c: char| !c.is_ascii_digit() && c != '.')?);
    let n: f64 = number.parse().ok()?;
    let scale = match unit {
        "ms" => 1e3,
        "s" => 1e6,
        "m" | "min" => 60e6,
        "h" => 3600e6,
        "d" => 86400e6,
        _ => return None,
    };
    Some((n * scale) as u64)
}

impl Journal {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
            next: Mutex::new(1),
            file: Mutex::new(None),
        }
    }

    /// Also appends every entry, as JSON Lines, to a file.
    pub fn persist_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        *self.file.lock().unwrap_or_else(|p| p.into_inner()) = Some(file);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &self,
        actor: String,
        method: &str,
        tier: Option<Tier>,
        session: Option<SessionHandle>,
        params: &Value,
        outcome: &str,
        summary: String,
    ) -> u64 {
        let seq = {
            let mut next = self.next.lock().unwrap_or_else(|p| p.into_inner());
            let seq = *next;
            *next += 1;
            seq
        };
        let entry = RecordEntry {
            seq,
            time_us: now_us(),
            age_s: 0.0,
            actor,
            method: method.to_owned(),
            tier,
            session,
            params: trim(params),
            outcome: outcome.to_owned(),
            summary,
        };
        if let Some(file) = self.file.lock().unwrap_or_else(|p| p.into_inner()).as_mut()
            && let Ok(line) = serde_json::to_string(&entry)
        {
            let _ = writeln!(file, "{line}");
        }
        let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        entries.push_back(entry);
        while entries.len() > KEEP {
            entries.pop_front();
        }
        seq
    }

    /// Entries matching a query, oldest first: the newest `limit` of them, and whether
    /// older ones matched too.
    pub fn query(
        &self,
        q: &RecordQuery,
        session: Option<SessionHandle>,
    ) -> (Vec<RecordEntry>, bool) {
        let now = now_us();
        let since = q
            .since
            .as_deref()
            .and_then(parse_since)
            .map(|back| now.saturating_sub(back));
        let text = q.text.as_deref().map(str::to_lowercase);
        let client = q.client.as_deref().map(str::to_lowercase);
        let entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let mut matched: Vec<RecordEntry> = entries
            .iter()
            .rev()
            .filter(|e| since.is_none_or(|t| e.time_us >= t))
            .filter(|e| session.is_none() || e.session.is_none() || e.session == session)
            .filter(|e| {
                client
                    .as_ref()
                    .is_none_or(|c| e.actor.to_lowercase().contains(c))
            })
            .filter(|e| {
                q.method
                    .as_ref()
                    .is_none_or(|m| e.method == *m || e.method.starts_with(&format!("{m}.")))
            })
            .filter(|e| {
                !q.changes_only || e.actor == "target" || e.tier.is_some_and(|t| t != Tier::Observe)
            })
            .filter(|e| !q.errors_only || e.outcome != "ok")
            .filter(|e| {
                text.as_ref().is_none_or(|t| {
                    e.summary.to_lowercase().contains(t)
                        || e.method.contains(t.as_str())
                        || e.params.to_string().to_lowercase().contains(t)
                })
            })
            .take(q.limit.clamp(1, 500) as usize + 1)
            .cloned()
            .collect();
        let more = matched.len() > q.limit.clamp(1, 500) as usize;
        matched.truncate(q.limit.clamp(1, 500) as usize);
        matched.reverse();
        for e in &mut matched {
            e.age_s = (now.saturating_sub(e.time_us)) as f64 / 1e6;
        }
        (matched, more)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn query() -> RecordQuery {
        serde_json::from_value(json!({})).unwrap()
    }

    #[test]
    fn entries_filter_and_trim() {
        let j = Journal::new();
        let long = "a".repeat(500);
        j.record(
            "agent".into(),
            "mem.read",
            Some(Tier::Observe),
            None,
            &json!({"x": long, "_meta": {}}),
            "ok",
            "read".into(),
        );
        j.record(
            "agent".into(),
            "core.halt",
            Some(Tier::Control),
            Some(SessionHandle(1)),
            &json!({}),
            "ok",
            "halted".into(),
        );
        j.record(
            "target".into(),
            "event.fault",
            None,
            Some(SessionHandle(1)),
            &json!({}),
            "ok",
            "HardFault".into(),
        );
        j.record(
            "person".into(),
            "flash.program",
            Some(Tier::Write),
            Some(SessionHandle(2)),
            &json!({}),
            "timeout",
            "flash timed out".into(),
        );

        let (all, more) = j.query(&query(), None);
        assert_eq!(all.len(), 4);
        assert!(!more);
        assert!(
            all[0].params["x"]
                .as_str()
                .unwrap()
                .ends_with("(500 characters)")
        );
        assert!(all[0].params.get("_meta").is_none());

        let mut q = query();
        q.changes_only = true;
        assert_eq!(j.query(&q, Some(SessionHandle(1))).0.len(), 2);
        let mut q = query();
        q.errors_only = true;
        assert_eq!(j.query(&q, None).0[0].method, "flash.program");
        let mut q = query();
        q.method = Some("core".into());
        assert_eq!(j.query(&q, None).0.len(), 1);
        let mut q = query();
        q.limit = 2;
        let (last_two, more) = j.query(&q, None);
        assert!(more);
        assert_eq!(last_two[1].method, "flash.program");
        assert_eq!(parse_since("-10m"), Some(600_000_000));
        assert_eq!(parse_since("30s"), Some(30_000_000));
        assert_eq!(parse_since("soon"), None);
    }
}
