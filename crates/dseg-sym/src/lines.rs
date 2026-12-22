//! The line table: addresses to source lines and back.

use crate::Symbols;
use crate::error::{Error, Result};
use crate::index::Index;

/// One row of the line table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub address: u64,
    pub file: u32,
    pub line: u32,
    pub column: u32,
    pub is_stmt: bool,
    pub prologue_end: bool,
}

/// A contiguous run of machine code and its rows, sorted by address.
#[derive(Clone, Debug)]
pub(crate) struct Sequence {
    pub start: u64,
    pub end: u64,
    pub rows: Vec<Row>,
}

/// The machine code of one source line around an address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineSpan {
    /// First address of the line's code in this run.
    pub start: u64,
    /// Address just past it.
    pub end: u64,
    /// Source file.
    pub file: String,
    /// Source line; 0 for compiler-generated code with no line.
    pub line: u32,
    /// Whether `start` is a recommended breakpoint location (`is_stmt`).
    pub is_stmt: bool,
}

/// Where a location such as `"main.c:42"` or `"pid_update"` is in the code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedLocation {
    /// Breakpoint addresses, lowest first: one per function the line has code in.
    pub addresses: Vec<u64>,
    /// The function of the first address.
    pub function: Option<String>,
    /// Source file of the first address.
    pub file: Option<String>,
    /// Source line of the first address.
    pub line: Option<u32>,
    /// Something to know, such as "line 41 has no code; using line 42".
    pub note: Option<String>,
}

/// Whether `path` names `query`: equal, or ending with it at a path separator.
pub(crate) fn path_matches(path: &str, query: &str) -> bool {
    let path = path.replace('\\', "/");
    let query = query.replace('\\', "/");
    let query = query.trim_start_matches("./");
    path == query
        || path
            .strip_suffix(query)
            .is_some_and(|rest| rest.ends_with('/'))
}

impl Index {
    /// The sequence and row index covering `address`.
    pub(crate) fn row_at(&self, address: u64) -> Option<(&Sequence, usize)> {
        let i = self.sequences.partition_point(|s| s.start <= address);
        let sequence = self.sequences[..i]
            .iter()
            .rev()
            .take(4)
            .find(|s| address < s.end)?;
        let r = sequence.rows.partition_point(|row| row.address <= address);
        Some((sequence, r.checked_sub(1)?))
    }

    pub(crate) fn line_at(&self, address: u64) -> Option<LineSpan> {
        let (sequence, i) = self.row_at(address)?;
        let row = sequence.rows[i];
        let same = |r: &Row| r.line == row.line && r.file == row.file;
        let mut first = i;
        while first > 0 && same(&sequence.rows[first - 1]) {
            first -= 1;
        }
        let mut last = i;
        while last + 1 < sequence.rows.len() && same(&sequence.rows[last + 1]) {
            last += 1;
        }
        let end = sequence
            .rows
            .get(last + 1)
            .map_or(sequence.end, |r| r.address);
        Some(LineSpan {
            start: sequence.rows[first].address,
            end,
            file: self.files[row.file as usize].clone(),
            line: row.line,
            is_stmt: sequence.rows[first].is_stmt,
        })
    }

    /// The first address of a function past its prologue: the first row marked
    /// `prologue_end`, else the second line's first row, else the function's address.
    pub(crate) fn after_prologue(&self, address: u64, end: u64) -> u64 {
        let Some((sequence, i)) = self.row_at(address) else {
            return address;
        };
        let rows = &sequence.rows[i..];
        let in_function = |r: &&Row| r.address < end;
        if let Some(row) = rows.iter().take_while(in_function).find(|r| r.prologue_end) {
            return row.address;
        }
        let first_line = rows[0].line;
        rows.iter()
            .take_while(in_function)
            .find(|r| r.line != first_line && r.line != 0 && r.is_stmt)
            .map_or(address, |r| r.address)
    }

    /// Addresses of statement rows of `line` in files matching `file`, one per function.
    fn line_addresses(&self, file: &str, line: u32) -> Vec<u64> {
        let files: Vec<u32> = (0..self.files.len() as u32)
            .filter(|&f| path_matches(&self.files[f as usize], file))
            .collect();
        let mut found: Vec<u64> = Vec::new();
        for sequence in &self.sequences {
            for row in &sequence.rows {
                if row.line == line && row.is_stmt && files.contains(&row.file) {
                    found.push(row.address);
                }
            }
        }
        found.sort();
        // One address per function: the lowest.
        let mut seen = std::collections::HashSet::new();
        found.retain(|&a| {
            let key = self.function_at(a).map(|f| f.address).unwrap_or(a);
            seen.insert(key)
        });
        found
    }
}

impl Symbols {
    /// The source line whose code contains `address`, and that code's address range.
    pub fn line_at(&self, address: u64) -> Option<LineSpan> {
        self.index.line_at(address)
    }

    /// Source files of the line table, as recorded.
    pub fn files(&self) -> &[String] {
        &self.index.files
    }

    /// Resolves a code location to breakpoint addresses. Takes:
    ///
    /// - `"file.c:42"`: the statements of line 42 of a file whose path ends with
    ///   `file.c`; if the line has no code, the next line within 20 that does;
    /// - `"pid_update"` or `"app::motor::step"`: the function's first line past its
    ///   prologue;
    /// - `"0x08000412"` or `"134218770"`: that address.
    pub fn resolve_location(&self, spec: &str) -> Result<ResolvedLocation> {
        let spec = spec.trim();
        let index = &self.index;
        let described = |addresses: Vec<u64>, note: Option<String>| {
            let first = addresses.first().copied();
            let span = first.and_then(|a| index.line_at(a));
            ResolvedLocation {
                function: first.and_then(|a| index.function_at(a).map(|f| f.name.clone())),
                file: span.as_ref().map(|s| s.file.clone()),
                line: span.map(|s| s.line),
                addresses,
                note,
            }
        };
        if let Some(address) = parse_address(spec) {
            return Ok(described(vec![address & !1], None));
        }
        if let Some((file, line)) = spec.rsplit_once(':')
            && !file.ends_with(':')
            && let Ok(line) = line.trim().parse::<u32>()
        {
            let file = file.trim();
            if !index.files.iter().any(|f| path_matches(f, file)) {
                return Err(Error::not_found(format!(
                    "no source file `{file}` in the image's line table{}",
                    suggest(file, index.files.iter().map(String::as_str))
                )));
            }
            for candidate in line..=line.saturating_add(20) {
                let addresses = index.line_addresses(file, candidate);
                if !addresses.is_empty() {
                    let note = (candidate != line)
                        .then(|| format!("line {line} has no code; using line {candidate}"));
                    return Ok(described(addresses, note));
                }
            }
            return Err(Error::not_found(format!(
                "{file}:{line} and the 20 lines after it have no code in the image"
            )));
        }
        let matches = self.functions_named(spec);
        if matches.is_empty() {
            return Err(Error::not_found(format!(
                "no function named `{spec}`{}",
                suggest(spec, index.functions.iter().map(|f| f.name.as_str()))
            )));
        }
        let addresses = matches
            .iter()
            .map(|f| index.after_prologue(f.address, f.address + f.size))
            .collect();
        Ok(described(addresses, None))
    }

    /// Functions whose name, or last path segment, is `name`.
    pub fn functions_named(&self, name: &str) -> Vec<&crate::Function> {
        let exact: Vec<_> = self
            .index
            .functions
            .iter()
            .filter(|f| f.name == name)
            .collect();
        if !exact.is_empty() {
            return exact;
        }
        self.index
            .functions
            .iter()
            .filter(|f| f.name.rsplit("::").next() == Some(name))
            .collect()
    }
}

/// An address written as hex (`0x8000412`) or decimal.
pub(crate) fn parse_address(s: &str) -> Option<u64> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(&hex.replace('_', ""), 16).ok()
    } else if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
        s.parse().ok()
    } else {
        None
    }
}

/// `"; did you mean x?"` for the closest of `names`, when one is close.
pub(crate) fn suggest<'a>(query: &str, names: impl Iterator<Item = &'a str>) -> String {
    let q = query.to_ascii_lowercase();
    let best = names
        .map(|n| {
            let short = n.rsplit(['/', '\\']).next().unwrap_or(n);
            (distance(&q, &short.to_ascii_lowercase()), n)
        })
        .min_by_key(|(d, _)| *d);
    match best {
        Some((d, name)) if d <= (q.len() / 3).max(2) => format!("; did you mean `{name}`?"),
        _ => String::new(),
    }
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != *cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_match_at_separators() {
        assert!(path_matches("src/main.c", "main.c"));
        assert!(path_matches("/abs/src/main.c", "src/main.c"));
        assert!(path_matches("main.c", "./main.c"));
        assert!(!path_matches("src/domain.c", "main.c"));
        assert!(path_matches("C:\\fw\\main.c", "fw/main.c"));
    }

    #[test]
    fn addresses_parse() {
        assert_eq!(parse_address("0x0800_0412"), Some(0x0800_0412));
        assert_eq!(parse_address("1024"), Some(1024));
        assert_eq!(parse_address("main"), None);
    }

    #[test]
    fn suggestions_are_close() {
        let names = ["pid_update", "motor_step", "main"];
        assert_eq!(
            suggest("pid_updte", names.iter().copied()),
            "; did you mean `pid_update`?"
        );
        assert_eq!(suggest("zzzzzzzz", names.iter().copied()), "");
    }
}
