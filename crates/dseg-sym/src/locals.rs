//! Scopes at an address: inlined calls, and the arguments and locals of a frame.

use gimli::{DebuggingInformationEntry, constants};
use serde_json::Value;

use crate::eval::{self, FrameInputs, Loc};
use crate::index::{DieRef, Index};
use crate::regs::Arch;
use crate::types::{self, TyRef};
use crate::value::{Data, Decoder, Limits};
use crate::{Frame, Memory, R, Symbols};

/// One source-level frame at an address: the function executing there and its line. A
/// call the compiler inlined gives a frame of its own, marked `inlined`, in front of the
/// function it was inlined into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineFrame {
    /// The function.
    pub function: Option<String>,
    /// Source file.
    pub file: Option<String>,
    /// Source line.
    pub line: Option<u32>,
    /// Whether this function was inlined into the next frame's.
    pub inlined: bool,
}

/// An argument or local variable and its value.
#[derive(Clone, Debug, PartialEq)]
pub struct Local {
    /// Name.
    pub name: String,
    /// Type, as C writes it.
    pub type_name: String,
    /// The value, decoded; `"<optimized out>"` when the compiler left no location here.
    pub value: Value,
    /// Where it lives: an address such as `"0x20001fe8"`, a register such as `"r4"`, or
    /// `"computed"` for a value the compiler describes without a location. `None` when
    /// optimized out.
    pub location: Option<String>,
    /// Whether it is a function argument.
    pub argument: bool,
}

/// A scope entry containing an address: the function, a lexical block or an inlined call.
#[derive(Clone, Copy, Debug)]
struct ScopeDie {
    die: DieRef,
    tag: gimli::DwTag,
}

/// A variable in scope in a frame, located.
pub(crate) struct ScopedVariable {
    pub name: String,
    pub ty: TyRef,
    pub loc: Loc,
    pub argument: bool,
}

impl Index {
    fn contains(&self, u: usize, entry: &DebuggingInformationEntry<R>, pc: u64) -> bool {
        let has_ranges = entry.attr_value(constants::DW_AT_low_pc).is_some()
            || entry.attr_value(constants::DW_AT_ranges).is_some();
        if !has_ranges {
            return entry.tag() == constants::DW_TAG_lexical_block;
        }
        let Ok(mut ranges) = self.dwarf.die_ranges(&self.units[u], entry) else {
            return false;
        };
        while let Ok(Some(r)) = ranges.next() {
            if r.begin <= pc && pc < r.end {
                return true;
            }
        }
        false
    }

    /// The scopes containing `pc`, from the function outward in to the innermost block.
    fn scope_chain(&self, pc: u64) -> Vec<ScopeDie> {
        let Some(die) = self.function_at(pc).and_then(|f| f.die) else {
            return Vec::new();
        };
        let mut chain = vec![ScopeDie {
            die,
            tag: constants::DW_TAG_subprogram,
        }];
        let unit = &self.units[die.unit];
        let Ok(mut tree) = unit.entries_tree(Some(die.offset)) else {
            return chain;
        };
        let Ok(root) = tree.root() else { return chain };
        self.descend(die.unit, root, pc, &mut chain);
        chain
    }

    fn descend(
        &self,
        u: usize,
        node: gimli::EntriesTreeNode<'_, '_, R>,
        pc: u64,
        chain: &mut Vec<ScopeDie>,
    ) {
        let mut children = node.children();
        while let Ok(Some(child)) = children.next() {
            let entry = child.entry();
            let tag = entry.tag();
            if (tag == constants::DW_TAG_lexical_block
                || tag == constants::DW_TAG_inlined_subroutine)
                && self.contains(u, entry, pc)
            {
                chain.push(ScopeDie {
                    die: DieRef {
                        unit: u,
                        offset: entry.offset(),
                    },
                    tag,
                });
                self.descend(u, child, pc, chain);
                return;
            }
        }
    }
}

impl Symbols {
    /// The source-level frames at `address`, innermost first: inlined calls, then the
    /// function they are inlined into. One frame when nothing is inlined there; empty
    /// when the address is in no known function.
    pub fn frames_at(&self, address: u64) -> Vec<InlineFrame> {
        self.frames_with_scopes(address)
            .into_iter()
            .map(|(f, _)| f)
            .collect()
    }

    /// Frames at `address` with the index of the scope in the chain each starts at.
    fn frames_with_scopes(&self, address: u64) -> Vec<(InlineFrame, usize)> {
        let index = &self.index;
        let Some(function) = index.function_at(address) else {
            return Vec::new();
        };
        let span = index.line_at(address);
        let mut file = span.as_ref().map(|s| s.file.clone());
        let mut line = span.map(|s| s.line).filter(|l| *l != 0);
        let chain = index.scope_chain(address);
        let mut frames = Vec::new();
        for (i, scope) in chain.iter().enumerate().rev() {
            if scope.tag != constants::DW_TAG_inlined_subroutine {
                continue;
            }
            let Some(entry) = index.entry(scope.die) else {
                continue;
            };
            frames.push((
                InlineFrame {
                    function: index.die_name(scope.die.unit, &entry),
                    file: file.clone(),
                    line,
                    inlined: true,
                },
                i,
            ));
            file = entry
                .attr_value(constants::DW_AT_call_file)
                .and_then(|v| v.udata_value())
                .and_then(|f| index.line_file(scope.die.unit, f));
            line = entry
                .attr_value(constants::DW_AT_call_line)
                .and_then(|v| v.udata_value())
                .map(|l| l as u32);
        }
        frames.push((
            InlineFrame {
                function: Some(function.name.clone()),
                file,
                line,
                inlined: false,
            },
            0,
        ));
        frames
    }

    /// The variables in scope at source-level frame `inline` of a physical frame (0 is the
    /// innermost inlined call, as [`frames_at`](Self::frames_at) orders them). Innermost
    /// declarations shadow outer ones; arguments come first.
    pub(crate) fn scoped_variables(
        &self,
        frame: &Frame,
        inline: usize,
        mem: &mut dyn Memory,
    ) -> Vec<ScopedVariable> {
        let index = &self.index;
        let pc = frame.lookup_pc;
        let chain = index.scope_chain(pc);
        if chain.is_empty() {
            return Vec::new();
        }
        let frames = self.frames_with_scopes(pc);
        let Some(&(_, start)) = frames.get(inline) else {
            return Vec::new();
        };
        let end = chain
            .iter()
            .enumerate()
            .skip(start + 1)
            .find(|(_, s)| s.tag == constants::DW_TAG_inlined_subroutine)
            .map_or(chain.len(), |(i, _)| i);

        let frame_base = self.frame_base(chain[0].die, frame, mem);
        let inputs = FrameInputs {
            regs: Some(&frame.regs),
            frame_base,
            cfa: frame.cfa,
        };
        let mut out: Vec<ScopedVariable> = Vec::new();
        for scope in &chain[start..end] {
            let unit = &index.units[scope.die.unit];
            let Ok(mut tree) = unit.entries_tree(Some(scope.die.offset)) else {
                continue;
            };
            let Ok(root) = tree.root() else { continue };
            let mut children = root.children();
            while let Ok(Some(child)) = children.next() {
                let e = child.entry();
                let argument = e.tag() == constants::DW_TAG_formal_parameter;
                if !argument && e.tag() != constants::DW_TAG_variable {
                    continue;
                }
                if e.attr_value(constants::DW_AT_declaration).is_some() {
                    continue;
                }
                let u = scope.die.unit;
                let Some(name) = index.die_name(u, e) else {
                    continue;
                };
                let ty = index.die_type(u, e).map_or(TyRef::Void, TyRef::Die);
                let size = types::size(index, &ty);
                let loc = if let Some(v) = e.attr_value(constants::DW_AT_location) {
                    eval::attr_location(index, u, v, pc, &inputs, mem, size)
                } else if let Some(v) = index.follow(u, e, constants::DW_AT_const_value) {
                    eval::const_value(v, size)
                        .map_or_else(|| Loc::Unavailable("optimized out".into()), Loc::Value)
                } else {
                    Loc::Unavailable("optimized out".into())
                };
                // Inner declarations shadow outer ones of the same name.
                out.retain(|v| v.name != name);
                out.push(ScopedVariable {
                    name,
                    ty,
                    loc,
                    argument,
                });
            }
        }
        out.sort_by_key(|v| !v.argument);
        out
    }

    /// The frame base (`DW_AT_frame_base`) of a function in a frame.
    fn frame_base(&self, function: DieRef, frame: &Frame, mem: &mut dyn Memory) -> Option<u64> {
        let index = &self.index;
        let entry = index.entry(function)?;
        let value = entry.attr_value(constants::DW_AT_frame_base)?;
        let inputs = FrameInputs {
            regs: Some(&frame.regs),
            frame_base: None,
            cfa: frame.cfa,
        };
        match eval::attr_location(
            index,
            function.unit,
            value,
            frame.lookup_pc,
            &inputs,
            mem,
            Some(4),
        ) {
            Loc::Register(r) => frame.regs.dwarf(r),
            Loc::Memory(a) => Some(a),
            Loc::Value(bytes) => Some(
                bytes
                    .iter()
                    .take(8)
                    .rev()
                    .fold(0u64, |acc, b| (acc << 8) | u64::from(*b)),
            ),
            Loc::Unavailable(_) => None,
        }
    }

    /// The arguments and locals of source-level frame `inline` of a physical frame,
    /// decoded. See [`frames_at`](Self::frames_at) for how inlined calls are numbered.
    pub fn locals(
        &self,
        frame: &Frame,
        inline: usize,
        mem: &mut dyn Memory,
        limits: Limits,
    ) -> Vec<Local> {
        let vars = self.scoped_variables(frame, inline, mem);
        vars.into_iter()
            .map(|v| {
                let type_name = types::name(&self.index, &v.ty);
                let location = describe(&v.loc, self.index.arch);
                let value = match Data::fetch(
                    mem,
                    &v.loc,
                    types::size(&self.index, &v.ty),
                    Some(&frame.regs),
                ) {
                    Ok(data) => {
                        let mut decoder = Decoder {
                            index: &self.index,
                            mem,
                            limits,
                            truncated: false,
                        };
                        decoder.value(&v.ty, &data, 0, None, 0)
                    }
                    Err(why) if matches!(v.loc, Loc::Unavailable(_)) => {
                        Value::String(format!("<{why}>"))
                    }
                    Err(why) => Value::String(format!("<unreadable: {why}>")),
                };
                Local {
                    name: v.name,
                    type_name,
                    value,
                    location,
                    argument: v.argument,
                }
            })
            .collect()
    }
}

/// A location in words: an address, a register of an `arch` core, or `computed`.
pub(crate) fn describe(loc: &Loc, arch: Arch) -> Option<String> {
    match loc {
        Loc::Memory(a) => Some(format!("{a:#010x}")),
        Loc::Register(r) => Some(arch.dwarf_name(*r)),
        Loc::Value(_) => Some("computed".into()),
        Loc::Unavailable(_) => None,
    }
}
