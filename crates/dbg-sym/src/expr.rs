//! Variable expressions: `g_motor.pid.kp`, `ctrl->ki`, `errors[2]`, `*ptr`, `&g_config`,
//! `main.c::counter`, `motor_step::calls`, `app::STATE`.

use serde_json::Value;

use crate::error::{Error, Result};
use crate::eval::Loc;
use crate::index::Global;
use crate::lines::{path_matches, suggest};
use crate::locals::describe;
use crate::types::{self, Member, Shape, TyRef};
use crate::value::{self, Data, Decoder, Limits};
use crate::{Frame, Memory, Registers, Symbols};

/// A decoded variable expression.
#[derive(Clone, Debug, PartialEq)]
pub struct Inspection {
    /// The expression.
    pub expression: String,
    /// Its type, as C writes it.
    pub type_name: String,
    /// The value, decoded.
    pub value: Value,
    /// Its address, when it is in memory.
    pub address: Option<u64>,
    /// Size in bytes, when known.
    pub size: Option<u64>,
    /// Whether arrays or nesting were cut short by the limits.
    pub truncated: bool,
    /// Where it lives: an address, a register such as `"r4"`, or `"computed"`.
    pub location: Option<String>,
}

/// Where a variable write goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteTarget {
    /// Bytes to write at an address. For a bitfield these are the bytes that hold it,
    /// with the field's neighbours unchanged.
    Memory {
        /// Address.
        address: u64,
        /// Bytes.
        bytes: Vec<u8>,
    },
    /// A core register's new value, for a variable the compiler keeps in a register.
    Register {
        /// The register's name, such as `"r4"` or `"s0"`.
        name: String,
        /// Its new value: 32 bits wide on Cortex-M and RV32, 64 on RV64.
        value: u64,
    },
}

/// A checked variable write, ready to perform.
#[derive(Clone, Debug, PartialEq)]
pub struct Write {
    /// The expression.
    pub expression: String,
    /// Its type, as C writes it.
    pub type_name: String,
    /// The value before the write.
    pub old: Value,
    /// What to write where.
    pub target: WriteTarget,
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Ident(String),
    Number(i64),
    Path,
    Dot,
    Arrow,
    Star,
    Amp,
    LBracket,
    RBracket,
    LParen,
    RParen,
}

fn tokenize(s: &str) -> Result<Vec<Token>> {
    let chars: Vec<char> = s.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            ' ' | '\t' => i += 1,
            '.' => {
                tokens.push(Token::Dot);
                i += 1;
            }
            '*' => {
                tokens.push(Token::Star);
                i += 1;
            }
            '&' => {
                tokens.push(Token::Amp);
                i += 1;
            }
            '[' => {
                tokens.push(Token::LBracket);
                i += 1;
            }
            ']' => {
                tokens.push(Token::RBracket);
                i += 1;
            }
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            '-' if chars.get(i + 1) == Some(&'>') => {
                tokens.push(Token::Arrow);
                i += 2;
            }
            ':' if chars.get(i + 1) == Some(&':') => {
                tokens.push(Token::Path);
                i += 2;
            }
            c if c.is_ascii_digit() || c == '-' => {
                let start = i;
                i += 1;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let text: String = chars[start..i].iter().collect();
                let parsed = crate::lines::parse_address(text.trim_start_matches('-'))
                    .ok_or_else(|| Error::syntax(format!("`{text}` is not a number")))?;
                let n = i64::try_from(parsed)
                    .map_err(|_| Error::syntax(format!("`{text}` is too large")))?;
                tokens.push(Token::Number(if text.starts_with('-') { -n } else { n }));
            }
            c if c.is_alphabetic() || c == '_' || c == '$' => {
                let start = i;
                while i < chars.len()
                    && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$')
                {
                    i += 1;
                }
                tokens.push(Token::Ident(chars[start..i].iter().collect()));
            }
            other => {
                return Err(Error::syntax(format!(
                    "unexpected `{other}` in the expression; expressions take names, `.member`, `->member`, `[index]`, `*` and `&`"
                )));
            }
        }
    }
    Ok(tokens)
}

#[derive(Clone, Debug, PartialEq)]
enum Expr {
    Name(Vec<String>),
    Member(Box<Expr>, String, bool),
    Index(Box<Expr>, i64),
    Deref(Box<Expr>),
    AddressOf(Box<Expr>),
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn next(&mut self) -> Option<Token> {
        let t = self.tokens.get(self.at).cloned();
        self.at += 1;
        t
    }

    fn unary(&mut self) -> Result<Expr> {
        match self.peek() {
            Some(Token::Star) => {
                self.at += 1;
                Ok(Expr::Deref(Box::new(self.unary()?)))
            }
            Some(Token::Amp) => {
                self.at += 1;
                Ok(Expr::AddressOf(Box::new(self.unary()?)))
            }
            _ => self.postfix(),
        }
    }

    fn postfix(&mut self) -> Result<Expr> {
        let mut e = self.primary()?;
        loop {
            match self.peek() {
                Some(Token::Dot) | Some(Token::Arrow) => {
                    let arrow = self.next() == Some(Token::Arrow);
                    match self.next() {
                        Some(Token::Ident(name)) => e = Expr::Member(Box::new(e), name, arrow),
                        _ => return Err(Error::syntax("expected a member name after `.` or `->`")),
                    }
                }
                Some(Token::LBracket) => {
                    self.at += 1;
                    let i = match self.next() {
                        Some(Token::Number(n)) => n,
                        _ => {
                            return Err(Error::syntax(
                                "array indexes must be numbers, such as `errors[2]`",
                            ));
                        }
                    };
                    if self.next() != Some(Token::RBracket) {
                        return Err(Error::syntax("expected `]`"));
                    }
                    e = Expr::Index(Box::new(e), i);
                }
                _ => return Ok(e),
            }
        }
    }

    fn primary(&mut self) -> Result<Expr> {
        match self.next() {
            Some(Token::LParen) => {
                let e = self.unary()?;
                if self.next() != Some(Token::RParen) {
                    return Err(Error::syntax("expected `)`"));
                }
                Ok(e)
            }
            Some(Token::Ident(first)) => {
                let mut path = vec![first];
                while self.peek() == Some(&Token::Path) {
                    self.at += 1;
                    match self.next() {
                        Some(Token::Ident(n)) => path.push(n),
                        _ => return Err(Error::syntax("expected a name after `::`")),
                    }
                }
                Ok(Expr::Name(path))
            }
            Some(other) => Err(Error::syntax(format!(
                "unexpected {other:?} in the expression"
            ))),
            None => Err(Error::syntax("the expression is empty")),
        }
    }
}

/// Splits `file.c::name` into the file and the rest.
fn split_file_scope(expression: &str) -> (Option<&str>, &str) {
    if let Some((file, rest)) = expression.split_once("::") {
        let file = file.trim();
        let looks_like_file = file.contains('.')
            && !file.contains(['(', '*', '&', '[', ' '])
            && file.rsplit('.').next().is_some_and(|ext| {
                ["c", "cc", "cpp", "cxx", "h", "hpp", "rs", "s", "S"].contains(&ext)
            });
        if looks_like_file {
            return (Some(file), rest);
        }
    }
    (None, expression)
}

/// An evaluated expression: a typed location.
#[derive(Clone, Debug)]
struct Place {
    ty: TyRef,
    loc: Loc,
    bits: Option<(u64, u64)>,
}

/// The frame an expression is evaluated in: a physical frame and the source-level
/// (inlined) frame within it.
#[derive(Clone, Copy)]
struct Scope<'a> {
    frame: &'a Frame,
    inline: usize,
}

impl Symbols {
    fn parse_expression(expression: &str) -> Result<(Option<String>, Expr)> {
        let (file, rest) = split_file_scope(expression);
        let tokens = tokenize(rest)?;
        let mut parser = Parser { tokens, at: 0 };
        let e = parser.unary()?;
        if parser.at < parser.tokens.len() {
            return Err(Error::syntax(format!(
                "unexpected {:?} after the expression",
                parser.tokens[parser.at]
            )));
        }
        Ok((file.map(str::to_owned), e))
    }

    fn global_place(&self, g: &Global) -> Place {
        Place {
            ty: g.ty.map_or(TyRef::Void, TyRef::Die),
            loc: Loc::Memory(g.address),
            bits: None,
        }
    }

    fn resolve_name(
        &self,
        path: &[String],
        file: Option<&str>,
        scope: Option<Scope<'_>>,
        mem: &mut dyn Memory,
    ) -> Result<Place> {
        let joined = path.join("::");
        if let (Some(scope), None, [name]) = (scope, file, path) {
            let vars = self.scoped_variables(scope.frame, scope.inline, mem);
            if let Some(v) = vars.into_iter().find(|v| &v.name == name) {
                return Ok(Place {
                    ty: v.ty,
                    loc: v.loc,
                    bits: None,
                });
            }
        }
        let globals = &self.index.globals;
        let last = path.last().map(String::as_str).unwrap_or_default();
        let mut found: Vec<&Global> = match file {
            Some(file) => globals
                .iter()
                .filter(|g| {
                    let in_file = g
                        .unit_file
                        .as_deref()
                        .is_some_and(|f| path_matches(f, file))
                        || g.file.as_deref().is_some_and(|f| path_matches(f, file));
                    in_file
                        && (g.name == joined
                            || (path.len() == 2
                                && g.function.as_deref() == Some(&path[0])
                                && g.name == last))
                })
                .collect(),
            None => {
                let exact: Vec<&Global> = globals
                    .iter()
                    .filter(|g| g.function.is_none() && g.name == joined)
                    .collect();
                if !exact.is_empty() {
                    exact
                } else if path.len() >= 2 {
                    let function = path[..path.len() - 1].join("::");
                    let statics: Vec<&Global> = globals
                        .iter()
                        .filter(|g| {
                            g.function.as_deref() == Some(function.as_str()) && g.name == last
                        })
                        .collect();
                    if !statics.is_empty() {
                        statics
                    } else {
                        let suffix = format!("::{joined}");
                        globals
                            .iter()
                            .filter(|g| g.name.ends_with(&suffix))
                            .collect()
                    }
                } else {
                    let suffix = format!("::{joined}");
                    globals
                        .iter()
                        .filter(|g| g.function.is_none() && g.name.ends_with(&suffix))
                        .collect()
                }
            }
        };
        if found.len() > 1 {
            // Prefer the definition in the frame's own file, then visible ones.
            let frame_unit = scope
                .and_then(|s| self.index.function_at(s.frame.lookup_pc))
                .and_then(|f| f.die)
                .map(|d| d.unit);
            if let Some(unit) = frame_unit {
                let local: Vec<&Global> = found
                    .iter()
                    .copied()
                    .filter(|g| g.die.is_some_and(|d| d.unit == unit))
                    .collect();
                if local.len() == 1 {
                    found = local;
                }
            }
        }
        if found.len() > 1 {
            let external: Vec<&Global> = found.iter().copied().filter(|g| g.external).collect();
            if external.len() == 1 {
                found = external;
            }
        }
        match found.as_slice() {
            [g] => Ok(self.global_place(g)),
            [] => {
                if file.is_none() && !self.functions_named(&joined).is_empty() {
                    return Err(Error::not_found(format!(
                        "`{joined}` is a function, not a variable; look it up with sym.lookup"
                    )));
                }
                let mut names: Vec<&str> = globals.iter().map(|g| g.name.as_str()).collect();
                let locals: Vec<String> = match scope {
                    Some(s) => self
                        .scoped_variables(s.frame, s.inline, mem)
                        .into_iter()
                        .map(|v| v.name)
                        .collect(),
                    None => Vec::new(),
                };
                names.extend(locals.iter().map(String::as_str));
                let where_ = if scope.is_some() {
                    "in this frame or among globals"
                } else {
                    "among globals (pass a frame for locals)"
                };
                Err(Error::not_found(format!(
                    "no variable `{joined}`{} {where_}{}",
                    file.map(|f| format!(" in {f}")).unwrap_or_default(),
                    suggest(&joined, names.into_iter())
                )))
            }
            many => {
                let places: Vec<String> = many
                    .iter()
                    .map(|g| {
                        let f = g
                            .unit_file
                            .clone()
                            .or_else(|| g.file.clone())
                            .unwrap_or_default();
                        format!("{f}::{}", g.name)
                    })
                    .collect();
                Err(Error::not_found(format!(
                    "`{joined}` is ambiguous; name one of {}",
                    places.join(", ")
                )))
            }
        }
    }

    fn read_pointer(
        &self,
        place: &Place,
        regs: Option<&Registers>,
        mem: &mut dyn Memory,
    ) -> Result<u64> {
        let size = types::size(&self.index, &place.ty).unwrap_or(4);
        let data = Data::fetch(mem, &place.loc, Some(size), regs).map_err(Error::Unavailable)?;
        Ok(data
            .bytes
            .iter()
            .take(size as usize)
            .rev()
            .fold(0u64, |acc, b| (acc << 8) | u64::from(*b)))
    }

    fn offset(
        &self,
        place: &Place,
        offset: u64,
        size: Option<u64>,
        regs: Option<&Registers>,
        mem: &mut dyn Memory,
    ) -> Result<Loc> {
        Ok(match &place.loc {
            Loc::Memory(a) => Loc::Memory(a + offset),
            Loc::Unavailable(why) => Loc::Unavailable(why.clone()),
            other => {
                let total = types::size(&self.index, &place.ty).unwrap_or(4);
                let data =
                    Data::fetch(mem, other, Some(total), regs).map_err(Error::Unavailable)?;
                let end = (offset + size.unwrap_or(total - offset.min(total))) as usize;
                let bytes = data
                    .bytes
                    .get(offset as usize..end.min(data.bytes.len()))
                    .unwrap_or(&[])
                    .to_vec();
                Loc::Value(bytes)
            }
        })
    }

    fn find_member(&self, ty: &TyRef, name: &str) -> Option<(Member, u64)> {
        let Shape::Struct { members, .. } = types::shape(&self.index, ty) else {
            return None;
        };
        for m in &members {
            if m.name.as_deref() == Some(name) {
                return Some((m.clone(), m.offset));
            }
        }
        // Members of anonymous structs and unions belong to the parent.
        for m in members.iter().filter(|m| m.name.is_none()) {
            if let Some((inner, offset)) = self.find_member(&m.ty, name) {
                return Some((inner, m.offset + offset));
            }
        }
        None
    }

    fn evaluate(
        &self,
        e: &Expr,
        file: Option<&str>,
        scope: Option<Scope<'_>>,
        mem: &mut dyn Memory,
    ) -> Result<Place> {
        let regs = scope.map(|s| &s.frame.regs);
        let index = &self.index;
        match e {
            Expr::Name(path) => self.resolve_name(path, file, scope, mem),
            Expr::Member(inner, name, arrow) => {
                let mut place = self.evaluate(inner, file, scope, mem)?;
                let is_pointer = matches!(types::shape(index, &place.ty), Shape::Pointer { .. });
                if *arrow || is_pointer {
                    place = self.deref(place, regs, mem)?;
                }
                let Some((member, offset)) = self.find_member(&place.ty, name) else {
                    let type_name = types::name(index, &place.ty);
                    let members: Vec<String> = match types::shape(index, &place.ty) {
                        Shape::Struct { members, .. } => {
                            members.iter().filter_map(|m| m.name.clone()).collect()
                        }
                        _ => {
                            return Err(Error::not_found(format!(
                                "{type_name} has no members; `.{name}` needs a struct or union"
                            )));
                        }
                    };
                    return Err(Error::not_found(format!(
                        "{type_name} has no member `{name}`; it has {}",
                        members.join(", ")
                    )));
                };
                let size = types::size(index, &member.ty);
                let loc = self.offset(&place, offset, size, regs, mem)?;
                Ok(Place {
                    ty: member.ty,
                    loc,
                    bits: member.bits,
                })
            }
            Expr::Index(inner, i) => {
                let place = self.evaluate(inner, file, scope, mem)?;
                let type_name = types::name(index, &place.ty);
                match types::shape(index, &place.ty) {
                    Shape::Array { element, count } => {
                        if *i < 0 || count.is_some_and(|c| *i as u64 >= c) {
                            return Err(Error::unavailable(format!(
                                "index {i} is out of range for {type_name}{}",
                                count
                                    .map(|c| format!(" (0 to {})", c.saturating_sub(1)))
                                    .unwrap_or_default()
                            )));
                        }
                        let size = types::size(index, &element).unwrap_or(0);
                        let loc = self.offset(&place, *i as u64 * size, Some(size), regs, mem)?;
                        Ok(Place {
                            ty: element,
                            loc,
                            bits: None,
                        })
                    }
                    Shape::Pointer { target, .. } => {
                        let base = self.read_pointer(&place, regs, mem)?;
                        let size = types::size(index, &target).unwrap_or(1);
                        Ok(Place {
                            ty: target,
                            loc: Loc::Memory((base as i64 + i * size as i64) as u64),
                            bits: None,
                        })
                    }
                    _ => Err(Error::type_error(format!(
                        "{type_name} is not an array or pointer"
                    ))),
                }
            }
            Expr::Deref(inner) => {
                let place = self.evaluate(inner, file, scope, mem)?;
                self.deref(place, regs, mem)
            }
            Expr::AddressOf(inner) => {
                let place = self.evaluate(inner, file, scope, mem)?;
                match place.loc {
                    Loc::Memory(a) if place.bits.is_none() => Ok(Place {
                        ty: TyRef::PointerTo(Box::new(place.ty)),
                        loc: Loc::Value((a as u32).to_le_bytes().to_vec()),
                        bits: None,
                    }),
                    Loc::Memory(_) => Err(Error::unavailable("a bitfield has no address")),
                    other => Err(Error::unavailable(format!(
                        "it has no address: it is {}",
                        describe(&other, self.index.arch)
                            .map_or("optimized out".to_owned(), |d| format!("in {d}"))
                    ))),
                }
            }
        }
    }

    fn deref(&self, place: Place, regs: Option<&Registers>, mem: &mut dyn Memory) -> Result<Place> {
        let type_name = types::name(&self.index, &place.ty);
        match types::shape(&self.index, &place.ty) {
            Shape::Pointer { target, .. } => {
                let address = self.read_pointer(&place, regs, mem)?;
                if address == 0 {
                    return Err(Error::unavailable(format!("the {type_name} is NULL")));
                }
                Ok(Place {
                    ty: target,
                    loc: Loc::Memory(address),
                    bits: None,
                })
            }
            Shape::Array { element, .. } => Ok(Place {
                ty: element,
                loc: place.loc,
                bits: None,
            }),
            _ => Err(Error::type_error(format!("{type_name} is not a pointer"))),
        }
    }

    fn place(
        &self,
        expression: &str,
        frame: Option<(&Frame, usize)>,
        mem: &mut dyn Memory,
    ) -> Result<Place> {
        let (file, e) = Self::parse_expression(expression)?;
        let scope = frame.map(|(frame, inline)| Scope { frame, inline });
        self.evaluate(&e, file.as_deref(), scope, mem)
    }

    /// Evaluates a variable expression and decodes its value.
    ///
    /// `frame` is a physical frame from [`unwind`](Self::unwind) and the source-level
    /// frame within it (0 is the innermost inlined call); without it only globals and
    /// statics are in scope.
    pub fn inspect(
        &self,
        expression: &str,
        frame: Option<(&Frame, usize)>,
        mem: &mut dyn Memory,
        limits: Limits,
    ) -> Result<Inspection> {
        let place = self.place(expression, frame, mem)?;
        let regs = frame.map(|(f, _)| &f.regs);
        let size = types::size(&self.index, &place.ty);
        let data = Data::fetch(mem, &place.loc, size, regs).map_err(|e| match &place.loc {
            Loc::Unavailable(_) => Error::Unavailable(format!("`{expression}` is {e}")),
            _ => Error::Memory(format!("could not read `{expression}`: {e}")),
        })?;
        let mut decoder = Decoder {
            index: &self.index,
            mem,
            limits,
            truncated: false,
        };
        let value = decoder.value(&place.ty, &data, 0, place.bits, 0);
        Ok(Inspection {
            expression: expression.trim().to_owned(),
            type_name: types::name(&self.index, &place.ty),
            value,
            address: match place.loc {
                Loc::Memory(a) => Some(a),
                _ => None,
            },
            size,
            truncated: decoder.truncated,
            location: describe(&place.loc, self.index.arch),
        })
    }

    /// Checks a write of `value` to a variable expression against its type, and says
    /// what to write where. Nothing is written: the caller performs the write.
    pub fn prepare_write(
        &self,
        expression: &str,
        frame: Option<(&Frame, usize)>,
        mem: &mut dyn Memory,
        value: &Value,
    ) -> Result<Write> {
        let place = self.place(expression, frame, mem)?;
        let regs = frame.map(|(f, _)| &f.regs);
        let type_name = types::name(&self.index, &place.ty);
        let encoded = value::encode(&self.index, &place.ty, value, place.bits)?;
        let size = types::size(&self.index, &place.ty);
        let old = match Data::fetch(mem, &place.loc, size, regs) {
            Ok(data) => {
                let mut decoder = Decoder {
                    index: &self.index,
                    mem,
                    limits: Limits::default(),
                    truncated: false,
                };
                decoder.value(&place.ty, &data, 0, place.bits, 0)
            }
            Err(e) => Value::String(format!("<unreadable: {e}>")),
        };
        let merge = |current: u64, new: &[u8], (bit, width): (u64, u64)| -> u64 {
            let field = new
                .iter()
                .take(8)
                .rev()
                .fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
            let mask = if width >= 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            } << bit;
            (current & !mask) | ((field << bit) & mask)
        };
        let target = match place.loc {
            Loc::Memory(address) => match place.bits {
                Some((bit, width)) => {
                    let n = (bit + width).div_ceil(8) as usize;
                    let mut current = vec![0u8; n];
                    mem.read(address, &mut current).map_err(Error::Memory)?;
                    let raw = current
                        .iter()
                        .rev()
                        .fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
                    let merged = merge(raw, &encoded, (bit, width));
                    WriteTarget::Memory {
                        address,
                        bytes: merged.to_le_bytes()[..n].to_vec(),
                    }
                }
                None => WriteTarget::Memory {
                    address,
                    bytes: encoded,
                },
            },
            Loc::Register(r) => {
                let current = regs.and_then(|regs| regs.dwarf(r)).unwrap_or(0);
                let raw = match place.bits {
                    Some(bits) => merge(current, &encoded, bits),
                    None => encoded
                        .iter()
                        .take(self.index.arch.word_bytes())
                        .rev()
                        .fold(0u64, |acc, b| (acc << 8) | u64::from(*b)),
                };
                if !self.index.arch.writable(r) {
                    return Err(Error::unavailable(format!(
                        "`{expression}` is in {}, which cannot be written as one register",
                        self.index.arch.dwarf_name(r)
                    )));
                }
                WriteTarget::Register {
                    name: self.index.arch.dwarf_name(r),
                    value: raw,
                }
            }
            Loc::Value(_) => {
                return Err(Error::unavailable(format!(
                    "`{expression}` is computed by the compiler and has no storage to write"
                )));
            }
            Loc::Unavailable(why) => {
                return Err(Error::unavailable(format!("`{expression}` is {why}")));
            }
        };
        Ok(Write {
            expression: expression.trim().to_owned(),
            type_name,
            old,
            target,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expressions_parse() {
        let (file, e) = Symbols::parse_expression("main.c::counter").unwrap();
        assert_eq!(file.as_deref(), Some("main.c"));
        assert_eq!(e, Expr::Name(vec!["counter".into()]));
        let (_, e) = Symbols::parse_expression("ctrl->pid.kp").unwrap();
        assert_eq!(
            e,
            Expr::Member(
                Box::new(Expr::Member(
                    Box::new(Expr::Name(vec!["ctrl".into()])),
                    "pid".into(),
                    true
                )),
                "kp".into(),
                false
            )
        );
        let (_, e) = Symbols::parse_expression("*g_motors[0x1]").unwrap();
        assert_eq!(
            e,
            Expr::Deref(Box::new(Expr::Index(
                Box::new(Expr::Name(vec!["g_motors".into()])),
                1
            )))
        );
        let (file, e) = Symbols::parse_expression("app::motor::STATE").unwrap();
        assert_eq!(file, None);
        assert_eq!(
            e,
            Expr::Name(vec!["app".into(), "motor".into(), "STATE".into()])
        );
        assert!(Symbols::parse_expression("a +").is_err());
        assert!(Symbols::parse_expression("").is_err());
        assert!(Symbols::parse_expression("x[").is_err());
    }
}
