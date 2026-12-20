//! Numbers out of logs, plotted on the log's own timeline, with no firmware changes.
//!
//! Series come from `name=value` pairs in text lines, from numbers in CBOR maps, or from a
//! regular expression whose named groups name the series, such as
//! `temp=(?<temp>-?\d+(\.\d+)?)`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::record::Record;

/// One named series of points.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Series {
    /// The series name.
    pub name: String,
    /// `(host time in microseconds, value)`, in time order.
    pub points: Vec<(u64, f64)>,
}

/// Simple statistics of a series.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Stats {
    /// Number of points.
    pub count: usize,
    /// Smallest value.
    pub min: f64,
    /// Largest value.
    pub max: f64,
    /// Mean value.
    pub mean: f64,
    /// Last value.
    pub last: f64,
}

impl Series {
    /// Statistics, or `None` for an empty series.
    pub fn stats(&self) -> Option<Stats> {
        let last = self.points.last()?.1;
        let (mut min, mut max, mut sum) = (f64::INFINITY, f64::NEG_INFINITY, 0.0);
        for &(_, v) in &self.points {
            min = min.min(v);
            max = max.max(v);
            sum += v;
        }
        Some(Stats {
            count: self.points.len(),
            min,
            max,
            mean: sum / self.points.len() as f64,
            last,
        })
    }
}

/// Where series come from.
#[derive(Clone, Debug, Default)]
pub enum Source {
    /// Every `name=number` pair in text, and every number in CBOR values.
    #[default]
    Auto,
    /// A regular expression; each named group with a number is a series.
    Pattern(Regex),
}

static PAIR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b([A-Za-z_][\w.\[\]]*)\s*=\s*(-?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?)")
        .expect("valid regex")
});

fn flatten(prefix: &str, v: &serde_json::Value, out: &mut Vec<(String, f64)>) {
    match v {
        serde_json::Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                out.push((prefix.to_owned(), f));
            }
        }
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                let name = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten(&name, v, out);
            }
        }
        serde_json::Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                flatten(&format!("{prefix}[{i}]"), v, out);
            }
        }
        _ => {}
    }
}

/// Extracts series from records. With `only`, keeps just the named series.
pub fn extract(records: &[Record], source: &Source, only: &[String]) -> Vec<Series> {
    let mut map: BTreeMap<String, Vec<(u64, f64)>> = BTreeMap::new();
    let keep = |name: &str| only.is_empty() || only.iter().any(|o| o == name);
    for r in records.iter().filter(|r| r.kind.is_data()) {
        let t = r.host_time_us;
        match source {
            Source::Auto => {
                if let Some(v) = &r.value {
                    let mut pairs = Vec::new();
                    flatten("", v, &mut pairs);
                    for (name, value) in pairs {
                        if keep(&name) {
                            map.entry(name).or_default().push((t, value));
                        }
                    }
                } else {
                    for c in PAIR.captures_iter(&r.text) {
                        if let Ok(value) = c[2].parse::<f64>() {
                            if keep(&c[1]) {
                                map.entry(c[1].to_owned()).or_default().push((t, value));
                            }
                        }
                    }
                }
            }
            Source::Pattern(re) => {
                for c in re.captures_iter(&r.text) {
                    for name in re.capture_names().flatten() {
                        let Some(m) = c.name(name) else { continue };
                        if let Ok(value) = m.as_str().trim().parse::<f64>() {
                            if keep(name) {
                                map.entry(name.to_owned()).or_default().push((t, value));
                            }
                        }
                    }
                }
            }
        }
    }
    map.into_iter()
        .map(|(name, points)| Series { name, points })
        .collect()
}

/// A one-line sparkline of the values, `width` characters wide.
pub fn sparkline(series: &Series, width: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let Some(stats) = series.stats() else {
        return String::new();
    };
    let buckets = bucket(series, width);
    let range = stats.max - stats.min;
    buckets
        .iter()
        .map(|b| match b {
            None => ' ',
            Some(_) if range == 0.0 => BARS[3],
            Some(v) => {
                let i = ((v - stats.min) / range * 7.0).round() as usize;
                BARS[i.min(7)]
            }
        })
        .collect()
}

/// Averages a series into `width` equal time buckets.
fn bucket(series: &Series, width: usize) -> Vec<Option<f64>> {
    let (Some(first), Some(last)) = (series.points.first(), series.points.last()) else {
        return vec![None; width];
    };
    let (t0, t1) = (first.0, last.0.max(first.0 + 1));
    let mut sums = vec![(0.0, 0usize); width.max(1)];
    for &(t, v) in &series.points {
        let i = (((t - t0) as f64 / (t1 - t0) as f64) * (width as f64 - 1.0)).round() as usize;
        let slot = &mut sums[i.min(width.max(1) - 1)];
        slot.0 += v;
        slot.1 += 1;
    }
    sums.into_iter()
        .map(|(s, n)| (n > 0).then(|| s / n as f64))
        .collect()
}

fn axis_label(v: f64) -> String {
    let a = v.abs();
    if a != 0.0 && (a >= 1e6 || a < 1e-2) {
        format!("{v:.2e}")
    } else if a >= 100.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.2}")
    }
}

/// A line chart drawn with Unicode braille dots: each character cell holds 2×4 dots.
/// `width` and `height` are in character cells for the plot area; a value axis sits on the
/// left and the time span underneath.
pub fn chart(series: &Series, width: usize, height: usize) -> String {
    let (width, height) = (width.max(8), height.max(2));
    let Some(stats) = series.stats() else {
        return format!("{}: no points\n", series.name);
    };
    let (dots_w, dots_h) = (width * 2, height * 4);
    let values = bucket(series, dots_w);
    let (lo, hi) = if stats.max > stats.min {
        (stats.min, stats.max)
    } else {
        (stats.min - 1.0, stats.max + 1.0)
    };
    let mut cells = vec![vec![0u8; width]; height];
    let mut prev: Option<usize> = None;
    for (x, v) in values.iter().enumerate() {
        let Some(v) = v else {
            prev = None;
            continue;
        };
        let y = (((v - lo) / (hi - lo)) * (dots_h - 1) as f64).round() as usize;
        let y = dots_h - 1 - y.min(dots_h - 1);
        // Join consecutive points with a vertical run so steps read as lines.
        let (a, b) = match prev {
            Some(p) if p.abs_diff(y) > 1 => (p.min(y), p.max(y)),
            _ => (y, y),
        };
        for yy in a..=b {
            let bit = match (x % 2, yy % 4) {
                (0, 0) => 0x01,
                (0, 1) => 0x02,
                (0, 2) => 0x04,
                (0, 3) => 0x40,
                (1, 0) => 0x08,
                (1, 1) => 0x10,
                (1, 2) => 0x20,
                _ => 0x80,
            };
            cells[yy / 4][x / 2] |= bit;
        }
        prev = Some(y);
    }
    let top = axis_label(hi);
    let bottom = axis_label(lo);
    let label_w = top.len().max(bottom.len());
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}  min {}  max {}  mean {}  last {}  ({} points)",
        series.name,
        axis_label(stats.min),
        axis_label(stats.max),
        axis_label(stats.mean),
        axis_label(stats.last),
        stats.count
    );
    for (row, line) in cells.iter().enumerate() {
        let label = match row {
            0 => top.clone(),
            r if r == height - 1 => bottom.clone(),
            _ => String::new(),
        };
        let dots: String = line
            .iter()
            .map(|&b| char::from_u32(0x2800 + u32::from(b)).unwrap_or(' '))
            .collect();
        let _ = writeln!(out, "{label:>label_w$} ┤{dots}");
    }
    let first = series.points.first().map_or(0, |p| p.0);
    let last = series.points.last().map_or(0, |p| p.0);
    let span = format!(
        "{} → {} ({:.1} s)",
        crate::record::local_time(first),
        crate::record::local_time(last),
        (last - first) as f64 / 1e6
    );
    let _ = writeln!(out, "{:>label_w$} └{}", "", "─".repeat(width));
    let _ = writeln!(out, "{:>label_w$}  {span}", "");
    out
}

/// The series as CSV: `time_us,series,value` per point.
pub fn csv(series: &[Series]) -> String {
    let mut out = String::from("time_us,series,value\n");
    let mut rows: Vec<(u64, &str, f64)> = series
        .iter()
        .flat_map(|s| s.points.iter().map(move |&(t, v)| (t, s.name.as_str(), v)))
        .collect();
    rows.sort_by_key(|r| r.0);
    for (t, name, v) in rows {
        let _ = writeln!(out, "{t},{name},{v}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::Kind;
    use serde_json::json;

    fn text(t: u64, s: &str) -> Record {
        Record::new(Kind::Text, t, s)
    }

    #[test]
    fn pairs_in_text_become_series() {
        let records = [
            text(0, "motor: rpm=1200 current=0.42 temp=36.5"),
            text(1, "boot v1.2 at 0x08000000"),
            text(2, "motor: rpm=1250 current=-0.1e1 temp=36.9"),
        ];
        let s = extract(&records, &Source::Auto, &[]);
        let names: Vec<_> = s.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["current", "rpm", "temp"]);
        assert_eq!(s[1].points, [(0, 1200.0), (2, 1250.0)]);
        assert_eq!(s[0].points[1].1, -1.0);
        let only = extract(&records, &Source::Auto, &["temp".into()]);
        assert_eq!(only.len(), 1);
    }

    #[test]
    fn cbor_numbers_become_series() {
        let mut r = Record::new(Kind::Cbor, 5, "");
        r.value = Some(json!({"rpm": 900, "imu": {"x": 0.5, "ok": true}, "v": [3.3, 5.0]}));
        let s = extract(&[r], &Source::Auto, &[]);
        let names: Vec<_> = s.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["imu.x", "rpm", "v[0]", "v[1]"]);
    }

    #[test]
    fn patterns_name_their_series() {
        let re = Regex::new(r"T:(?<temp>\d+)C").unwrap();
        let s = extract(
            &[text(0, "T:41C"), text(1, "T:43C")],
            &Source::Pattern(re),
            &[],
        );
        assert_eq!(s[0].name, "temp");
        assert_eq!(s[0].stats().unwrap().mean, 42.0);
    }

    #[test]
    fn charts_and_sparklines_draw() {
        let series = Series {
            name: "rpm".into(),
            points: (0..50)
                .map(|i| (i * 100_000, (i as f64 / 5.0).sin()))
                .collect(),
        };
        let line = sparkline(&series, 20);
        assert_eq!(line.chars().count(), 20);
        let c = chart(&series, 30, 5);
        assert!(c.starts_with("rpm  min -1.00  max 1.00"), "{c}");
        assert_eq!(c.lines().count(), 1 + 5 + 2);
        assert!(c.lines().nth(1).unwrap().contains('┤'));
        assert!(c.chars().any(|ch| ('\u{2801}'..='\u{28FF}').contains(&ch)));
    }

    #[test]
    fn csv_is_long_format_in_time_order() {
        let a = Series {
            name: "a".into(),
            points: vec![(2, 1.0)],
        };
        let b = Series {
            name: "b".into(),
            points: vec![(1, 2.5)],
        };
        assert_eq!(csv(&[a, b]), "time_us,series,value\n1,b,2.5\n2,a,1\n");
    }
}
