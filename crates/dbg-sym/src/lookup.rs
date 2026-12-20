//! Finding symbols by name, pattern, source line or address.

use crate::Symbols;
use crate::lines::parse_address;
use crate::types::{self, TyRef};

/// What a symbol match is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    /// Code.
    Function,
    /// A global or static variable.
    Variable,
    /// A source line's code.
    Line,
}

impl SymbolKind {
    /// `"function"`, `"variable"` or `"line"`.
    pub fn as_str(self) -> &'static str {
        match self {
            SymbolKind::Function => "function",
            SymbolKind::Variable => "variable",
            SymbolKind::Line => "line",
        }
    }
}

/// One symbol found by [`Symbols::lookup`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolMatch {
    /// Name; `symbol+offset` for an address inside a symbol.
    pub name: String,
    /// What it is.
    pub kind: SymbolKind,
    /// Address.
    pub address: u64,
    /// Size in bytes, when known.
    pub size: Option<u64>,
    /// Source file.
    pub file: Option<String>,
    /// Source line.
    pub line: Option<u32>,
    /// Type: a variable's type, or a function's signature.
    pub type_name: Option<String>,
}

fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

impl Symbols {
    fn function_match(&self, f: &crate::Function, name: String, address: u64) -> SymbolMatch {
        let span = self.index.line_at(address);
        let signature = f.die.and_then(|d| {
            let entry = self.index.entry(d)?;
            let ret = self
                .index
                .die_type(d.unit, &entry)
                .map_or("void".to_owned(), |t| {
                    types::name(&self.index, &TyRef::Die(t))
                });
            let params = self
                .scoped_parameters(d)
                .into_iter()
                .map(|(n, t)| format!("{t} {n}"))
                .collect::<Vec<_>>();
            Some(format!(
                "{ret} ({})",
                if params.is_empty() {
                    "void".to_owned()
                } else {
                    params.join(", ")
                }
            ))
        });
        SymbolMatch {
            name,
            kind: SymbolKind::Function,
            address,
            size: (f.size > 0).then_some(f.size),
            file: span
                .as_ref()
                .map(|s| s.file.clone())
                .or_else(|| f.file.clone()),
            line: span.map(|s| s.line).or(f.line),
            type_name: signature,
        }
    }

    /// A function's parameter names and types.
    fn scoped_parameters(&self, d: crate::index::DieRef) -> Vec<(String, String)> {
        let index = &self.index;
        let mut out = Vec::new();
        let Ok(mut tree) = index.units[d.unit].entries_tree(Some(d.offset)) else {
            return out;
        };
        let Ok(root) = tree.root() else { return out };
        let mut children = root.children();
        while let Ok(Some(child)) = children.next() {
            let e = child.entry();
            if e.tag() == gimli::constants::DW_TAG_formal_parameter {
                let name = index.die_name(d.unit, e).unwrap_or_default();
                let ty = index.die_type(d.unit, e).map_or(TyRef::Void, TyRef::Die);
                out.push((name, types::name(index, &ty)));
            }
        }
        out
    }

    fn global_match(&self, g: &crate::Global, name: String) -> SymbolMatch {
        SymbolMatch {
            name,
            kind: SymbolKind::Variable,
            address: g.address,
            size: g.size,
            file: g.file.clone(),
            line: g.line,
            type_name: g.ty.map(|t| types::name(&self.index, &TyRef::Die(t))),
        }
    }

    fn global_display_name(g: &crate::Global) -> String {
        match &g.function {
            Some(f) => format!("{f}::{}", g.name),
            None => g.name.clone(),
        }
    }

    /// Finds symbols by name (`"pid_update"`), pattern (`"motor_*"`), source line
    /// (`"pid.c:88"`) or address (`"0x08000412"`), best first. Returns at most `limit`
    /// matches and whether there were more.
    pub fn lookup(&self, query: &str, limit: usize) -> (Vec<SymbolMatch>, bool) {
        let query = query.trim();
        let limit = limit.max(1);
        let mut out = Vec::new();
        if let Some(address) = parse_address(query) {
            if let Some(f) = self.index.function_at(address & !1) {
                let name = self.symbolize(address).unwrap_or_else(|| f.name.clone());
                out.push(self.function_match(f, name, address & !1));
            }
            if let Some(g) = self.index.global_at(address) {
                let name = self.symbolize(address).unwrap_or_else(|| g.name.clone());
                let mut m = self.global_match(g, name);
                m.address = address;
                out.push(m);
            }
            return (out, false);
        }
        if query.contains(':')
            && !query.contains("::")
            && let Ok(resolved) = self.resolve_location(query)
        {
            for address in resolved.addresses {
                let span = self.index.line_at(address);
                out.push(SymbolMatch {
                    name: self
                        .index
                        .function_at(address)
                        .map_or_else(|| format!("{address:#010x}"), |f| f.name.clone()),
                    kind: SymbolKind::Line,
                    address,
                    size: span.as_ref().map(|s| s.end - s.start),
                    file: span.as_ref().map(|s| s.file.clone()),
                    line: span.map(|s| s.line),
                    type_name: None,
                });
            }
            let more = out.len() > limit;
            out.truncate(limit);
            return (out, more);
        }

        // Rank: 0 exact, 1 last path segment, 2 prefix, 3 substring, 4 pattern.
        let pattern = query.contains(['*', '?']);
        let lower = query.to_lowercase();
        let rank = |name: &str| -> Option<u8> {
            if pattern {
                return glob(query, name).then_some(4);
            }
            let short = name.rsplit("::").next().unwrap_or(name);
            if name == query {
                Some(0)
            } else if short == query {
                Some(1)
            } else if short.to_lowercase().starts_with(&lower) {
                Some(2)
            } else if name.to_lowercase().contains(&lower) {
                Some(3)
            } else {
                None
            }
        };
        let mut ranked: Vec<(u8, usize, SymbolMatch)> = Vec::new();
        for f in &self.index.functions {
            if let Some(r) = rank(&f.name) {
                ranked.push((
                    r,
                    f.name.len(),
                    self.function_match(f, f.name.clone(), f.address),
                ));
            }
        }
        for g in &self.index.globals {
            let name = Self::global_display_name(g);
            if let Some(r) = rank(&name).or_else(|| rank(&g.name)) {
                ranked.push((r, name.len(), self.global_match(g, name)));
            }
        }
        ranked.sort_by(|a, b| (a.0, a.1, &a.2.name).cmp(&(b.0, b.1, &b.2.name)));
        let more = ranked.len() > limit;
        out.extend(ranked.into_iter().take(limit).map(|(_, _, m)| m));
        (out, more)
    }
}

#[cfg(test)]
mod tests {
    use super::glob;

    #[test]
    fn globs_match() {
        assert!(glob("motor_*", "motor_step"));
        assert!(glob("*step", "motor_step"));
        assert!(glob("m?in", "main"));
        assert!(!glob("motor_*", "pid_update"));
        assert!(glob("*", "anything"));
    }
}
