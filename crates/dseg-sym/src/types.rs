//! DWARF types: their shapes, sizes and C-style names.

use gimli::{AttributeValue, DebuggingInformationEntry, constants};

use crate::R;
use crate::index::{DieRef, Index};

/// A type: a DWARF type entry, or one made while evaluating an expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TyRef {
    /// `void`, or a type the debug information leaves out.
    Void,
    /// A type entry.
    Die(DieRef),
    /// The dimensions of an array type entry from the given one on, for indexing
    /// multidimensional arrays.
    SubArray(DieRef, usize),
    /// A pointer to a type, for `&expression`.
    PointerTo(Box<TyRef>),
}

/// A type with typedefs and qualifiers stripped, ready for decoding.
#[derive(Clone, Debug)]
pub(crate) enum Shape {
    Void,
    Base {
        encoding: gimli::DwAte,
        size: u64,
        /// Whether it is C's plain `char`, so that arrays of it read as text.
        text: bool,
    },
    Pointer {
        target: TyRef,
        size: u64,
    },
    Struct {
        size: u64,
        members: Vec<Member>,
        variants: Option<Variants>,
    },
    Array {
        element: TyRef,
        count: Option<u64>,
    },
    Enum {
        size: u64,
        signed: bool,
        enumerators: Vec<(String, u64)>,
    },
    Function,
}

/// A struct or union member.
#[derive(Clone, Debug)]
pub(crate) struct Member {
    /// `None` for an anonymous struct or union member, whose members belong to the parent.
    pub name: Option<String>,
    pub ty: TyRef,
    /// Byte offset of the member, or of the first byte holding a bitfield.
    pub offset: u64,
    /// For bitfields: bit offset from the least significant bit of the byte at `offset`
    /// (little-endian), and width in bits.
    pub bits: Option<(u64, u64)>,
}

/// A Rust-style enum's variant part.
#[derive(Clone, Debug)]
pub(crate) struct Variants {
    pub discriminant: Option<Member>,
    /// Discriminant value (`None` for the default variant), variant name and its member.
    pub variants: Vec<(Option<u64>, Member)>,
}

const QUALIFIERS: [gimli::DwTag; 5] = [
    constants::DW_TAG_typedef,
    constants::DW_TAG_const_type,
    constants::DW_TAG_volatile_type,
    constants::DW_TAG_restrict_type,
    constants::DW_TAG_atomic_type,
];

fn udata(entry: &DebuggingInformationEntry<R>, at: constants::DwAt) -> Option<u64> {
    let v = entry.attr_value(at)?;
    v.udata_value()
        .or_else(|| v.sdata_value().map(|s| s as u64))
}

/// Strips typedefs and qualifiers.
pub(crate) fn strip(index: &Index, ty: &TyRef) -> TyRef {
    let mut current = ty.clone();
    for _ in 0..16 {
        let TyRef::Die(d) = current else { break };
        let Some(entry) = index.entry(d) else { break };
        if !QUALIFIERS.contains(&entry.tag()) {
            break;
        }
        current = index
            .die_type(d.unit, &entry)
            .map_or(TyRef::Void, TyRef::Die);
    }
    current
}

/// The type's shape, with typedefs and qualifiers stripped.
pub(crate) fn shape(index: &Index, ty: &TyRef) -> Shape {
    match strip(index, ty) {
        TyRef::Void => Shape::Void,
        TyRef::PointerTo(target) => Shape::Pointer {
            target: *target,
            size: 4,
        },
        TyRef::SubArray(d, dim) => array_shape(index, d, dim),
        TyRef::Die(d) => {
            let Some(entry) = index.entry(d) else {
                return Shape::Void;
            };
            let target = || {
                index
                    .die_type(d.unit, &entry)
                    .map_or(TyRef::Void, TyRef::Die)
            };
            match entry.tag() {
                constants::DW_TAG_base_type => {
                    let encoding = match entry.attr_value(constants::DW_AT_encoding) {
                        Some(AttributeValue::Encoding(e)) => e,
                        _ => constants::DW_ATE_unsigned,
                    };
                    let name = index.die_name(d.unit, &entry).unwrap_or_default();
                    Shape::Base {
                        encoding,
                        size: udata(&entry, constants::DW_AT_byte_size).unwrap_or(0),
                        text: name == "char",
                    }
                }
                constants::DW_TAG_pointer_type
                | constants::DW_TAG_reference_type
                | constants::DW_TAG_rvalue_reference_type
                | constants::DW_TAG_ptr_to_member_type => Shape::Pointer {
                    target: target(),
                    size: udata(&entry, constants::DW_AT_byte_size).unwrap_or(4),
                },
                constants::DW_TAG_structure_type
                | constants::DW_TAG_class_type
                | constants::DW_TAG_union_type => struct_shape(index, d, &entry),
                constants::DW_TAG_array_type => array_shape(index, d, 0),
                constants::DW_TAG_enumeration_type => enum_shape(index, d, &entry),
                constants::DW_TAG_subroutine_type => Shape::Function,
                _ => Shape::Void,
            }
        }
    }
}

fn struct_shape(index: &Index, d: DieRef, entry: &DebuggingInformationEntry<R>) -> Shape {
    let size = udata(entry, constants::DW_AT_byte_size).unwrap_or(0);
    let mut members = Vec::new();
    let mut variants = None;
    let unit = &index.units[d.unit];
    let Ok(mut tree) = unit.entries_tree(Some(d.offset)) else {
        return Shape::Struct {
            size,
            members,
            variants,
        };
    };
    let Ok(root) = tree.root() else {
        return Shape::Struct {
            size,
            members,
            variants,
        };
    };
    let mut children = root.children();
    while let Ok(Some(child)) = children.next() {
        let e = child.entry();
        match e.tag() {
            constants::DW_TAG_member => {
                if e.attr_value(constants::DW_AT_external).is_some()
                    || e.attr_value(constants::DW_AT_declaration).is_some()
                {
                    // A C++ static member: not part of the object.
                    continue;
                }
                members.push(member(index, d.unit, e));
            }
            constants::DW_TAG_variant_part => {
                variants = Some(variant_part(index, d.unit, child));
            }
            _ => {}
        }
    }
    Shape::Struct {
        size,
        members,
        variants,
    }
}

fn member(index: &Index, u: usize, e: &DebuggingInformationEntry<R>) -> Member {
    let name = index.die_name(u, e);
    let ty = index.die_type(u, e).map_or(TyRef::Void, TyRef::Die);
    let mut offset = match e.attr_value(constants::DW_AT_data_member_location) {
        Some(AttributeValue::Exprloc(expr)) => {
            // DWARF 2 style: DW_OP_plus_uconst n.
            let mut ops = expr.operations(index.units[u].encoding());
            match ops.next() {
                Ok(Some(gimli::Operation::PlusConstant { value })) => value,
                _ => 0,
            }
        }
        Some(v) => v.udata_value().unwrap_or(0),
        None => 0,
    };
    let bit_size = udata(e, constants::DW_AT_bit_size);
    let bits = bit_size.map(|size| {
        if let Some(data_bit_offset) = udata(e, constants::DW_AT_data_bit_offset) {
            offset = data_bit_offset / 8;
            (data_bit_offset % 8, size)
        } else if let Some(msb_offset) = udata(e, constants::DW_AT_bit_offset) {
            // DWARF 2 and 3: counted from the most significant bit of a storage unit of
            // DW_AT_byte_size bytes at the member location.
            let storage = udata(e, constants::DW_AT_byte_size).unwrap_or(4) * 8;
            let lsb = storage.saturating_sub(msb_offset + size);
            offset += lsb / 8;
            (lsb % 8, size)
        } else {
            (0, size)
        }
    });
    Member {
        name,
        ty,
        offset,
        bits,
    }
}

fn variant_part(index: &Index, u: usize, node: gimli::EntriesTreeNode<'_, '_, R>) -> Variants {
    let discr_ref = node
        .entry()
        .attr_value(constants::DW_AT_discr)
        .and_then(|v| index.resolve(u, v));
    let mut discriminant = None;
    let mut variants = Vec::new();
    let mut children = node.children();
    while let Ok(Some(child)) = children.next() {
        let e = child.entry();
        match e.tag() {
            constants::DW_TAG_member => {
                if discr_ref.is_some_and(|r| r.offset == e.offset()) {
                    discriminant = Some(member(index, u, e));
                }
            }
            constants::DW_TAG_variant => {
                let value = udata(e, constants::DW_AT_discr_value);
                let mut inner = child.children();
                while let Ok(Some(m)) = inner.next() {
                    if m.entry().tag() == constants::DW_TAG_member {
                        variants.push((value, member(index, u, m.entry())));
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    Variants {
        discriminant,
        variants,
    }
}

/// Element counts of an array type's dimensions; `None` for an unknown bound.
fn dimensions(index: &Index, d: DieRef) -> Vec<Option<u64>> {
    let mut dims = Vec::new();
    let unit = &index.units[d.unit];
    let Ok(mut tree) = unit.entries_tree(Some(d.offset)) else {
        return dims;
    };
    let Ok(root) = tree.root() else { return dims };
    let mut children = root.children();
    while let Ok(Some(child)) = children.next() {
        let e = child.entry();
        if e.tag() != constants::DW_TAG_subrange_type {
            continue;
        }
        let count = udata(e, constants::DW_AT_count).or_else(|| {
            let upper = e.attr_value(constants::DW_AT_upper_bound)?;
            let upper = upper
                .sdata_value()
                .filter(|v| *v >= 0)
                .map(|v| v as u64)
                .or_else(|| upper.udata_value().filter(|v| *v < u64::from(u32::MAX)))?;
            let lower = udata(e, constants::DW_AT_lower_bound).unwrap_or(0);
            Some(upper + 1 - lower.min(upper + 1))
        });
        dims.push(count);
    }
    if dims.is_empty() {
        dims.push(None);
    }
    dims
}

fn array_shape(index: &Index, d: DieRef, dim: usize) -> Shape {
    let dims = dimensions(index, d);
    let element = if dim + 1 < dims.len() {
        TyRef::SubArray(d, dim + 1)
    } else {
        index
            .entry(d)
            .and_then(|e| index.die_type(d.unit, &e))
            .map_or(TyRef::Void, TyRef::Die)
    };
    Shape::Array {
        element,
        count: dims.get(dim).copied().flatten(),
    }
}

/// An enumerator's value, as the bits of a 64-bit integer.
///
/// The fixed-size forms do not say whether they are signed. Compilers write a value that
/// is not negative in the shortest of them that holds it unsigned, so 200 is one byte,
/// and use the signed variable-length form for negative values.
fn enumerator(value: &AttributeValue<R>) -> Option<u64> {
    match value {
        AttributeValue::Sdata(v) => Some(*v as u64),
        v => v
            .udata_value()
            .or_else(|| v.sdata_value().map(|s| s as u64)),
    }
}

fn enum_shape(index: &Index, d: DieRef, entry: &DebuggingInformationEntry<R>) -> Shape {
    let underlying = index.die_type(d.unit, entry).map(TyRef::Die);
    let size = udata(entry, constants::DW_AT_byte_size)
        .or_else(|| underlying.as_ref().and_then(|t| size(index, t)))
        .unwrap_or(4);
    let signed = underlying.as_ref().is_some_and(|t| {
        matches!(
            shape(index, t),
            Shape::Base { encoding, .. } if encoding == constants::DW_ATE_signed
                || encoding == constants::DW_ATE_signed_char
        )
    });
    let mask = if size >= 8 {
        u64::MAX
    } else {
        (1u64 << (size * 8)) - 1
    };
    let mut enumerators = Vec::new();
    let unit = &index.units[d.unit];
    if let Ok(mut tree) = unit.entries_tree(Some(d.offset))
        && let Ok(root) = tree.root()
    {
        let mut children = root.children();
        while let Ok(Some(child)) = children.next() {
            let e = child.entry();
            if e.tag() != constants::DW_TAG_enumerator {
                continue;
            }
            let Some(name) = index.die_name(d.unit, e) else {
                continue;
            };
            let value = e
                .attr_value(constants::DW_AT_const_value)
                .and_then(|v| enumerator(&v));
            if let Some(value) = value {
                enumerators.push((name, value & mask));
            }
        }
    }
    Shape::Enum {
        size,
        signed,
        enumerators,
    }
}

/// Size in bytes of a type entry.
pub(crate) fn size_of(index: &Index, d: DieRef) -> Option<u64> {
    size(index, &TyRef::Die(d))
}

/// Size in bytes.
pub(crate) fn size(index: &Index, ty: &TyRef) -> Option<u64> {
    let stripped = strip(index, ty);
    if let TyRef::Die(d) = &stripped
        && let Some(entry) = index.entry(*d)
        && let Some(size) = udata(&entry, constants::DW_AT_byte_size)
    {
        return Some(size);
    }
    match shape(index, &stripped) {
        Shape::Void | Shape::Function => None,
        Shape::Base { size, .. } | Shape::Enum { size, .. } => Some(size),
        Shape::Pointer { size, .. } => Some(size),
        Shape::Struct { size, .. } => Some(size),
        Shape::Array { element, count } => Some(count? * size(index, &element)?),
    }
}

/// The type's name as C writes it, such as `"struct pid_ctrl *"`, `"uint8_t[8]"` or
/// `"const char *"`.
pub(crate) fn name(index: &Index, ty: &TyRef) -> String {
    name_depth(index, ty, 0)
}

fn name_depth(index: &Index, ty: &TyRef, depth: usize) -> String {
    if depth > 12 {
        return "...".into();
    }
    let next = |t: &TyRef| name_depth(index, t, depth + 1);
    match ty {
        TyRef::Void => "void".into(),
        TyRef::PointerTo(target) => pointer_name(index, target, depth),
        TyRef::SubArray(d, dim) => {
            let dims = dimensions(index, *d);
            let element = index
                .entry(*d)
                .and_then(|e| index.die_type(d.unit, &e))
                .map_or(TyRef::Void, TyRef::Die);
            let mut name = next(&element);
            for count in &dims[(*dim).min(dims.len())..] {
                name.push_str(&count.map_or("[]".into(), |c| format!("[{c}]")));
            }
            name
        }
        TyRef::Die(d) => {
            let Some(entry) = index.entry(*d) else {
                return "?".into();
            };
            let own = index.die_name(d.unit, &entry);
            let target = index
                .die_type(d.unit, &entry)
                .map_or(TyRef::Void, TyRef::Die);
            let c_like = is_c(index, d.unit);
            match entry.tag() {
                constants::DW_TAG_base_type
                | constants::DW_TAG_typedef
                | constants::DW_TAG_unspecified_type => own.unwrap_or_else(|| "?".into()),
                constants::DW_TAG_pointer_type => {
                    own.unwrap_or_else(|| pointer_name(index, &target, depth))
                }
                constants::DW_TAG_reference_type => {
                    own.unwrap_or_else(|| format!("{} &", next(&target)))
                }
                constants::DW_TAG_rvalue_reference_type => {
                    own.unwrap_or_else(|| format!("{} &&", next(&target)))
                }
                tag @ (constants::DW_TAG_const_type
                | constants::DW_TAG_volatile_type
                | constants::DW_TAG_restrict_type
                | constants::DW_TAG_atomic_type) => {
                    let word = match tag {
                        constants::DW_TAG_const_type => "const",
                        constants::DW_TAG_volatile_type => "volatile",
                        constants::DW_TAG_restrict_type => "restrict",
                        _ => "_Atomic",
                    };
                    let inner = next(&target);
                    if matches!(shape(index, &target), Shape::Pointer { .. }) {
                        format!("{inner}{word}")
                    } else {
                        format!("{word} {inner}")
                    }
                }
                tag @ (constants::DW_TAG_structure_type
                | constants::DW_TAG_class_type
                | constants::DW_TAG_union_type
                | constants::DW_TAG_enumeration_type) => {
                    let keyword = match tag {
                        constants::DW_TAG_union_type => "union",
                        constants::DW_TAG_enumeration_type => "enum",
                        constants::DW_TAG_class_type => "class",
                        _ => "struct",
                    };
                    match own {
                        Some(n) if c_like => format!("{keyword} {n}"),
                        Some(n) => n,
                        None => format!("{keyword} <anonymous>"),
                    }
                }
                constants::DW_TAG_array_type => next(&TyRef::SubArray(*d, 0)),
                constants::DW_TAG_subroutine_type => function_name(index, *d, &entry, None),
                _ => own.unwrap_or_else(|| "?".into()),
            }
        }
    }
}

fn pointer_name(index: &Index, target: &TyRef, depth: usize) -> String {
    if let TyRef::Die(d) = strip(index, target)
        && let Some(entry) = index.entry(d)
        && entry.tag() == constants::DW_TAG_subroutine_type
    {
        return function_name(index, d, &entry, Some("(*)"));
    }
    let inner = name_depth(index, target, depth + 1);
    if inner.ends_with('*') {
        format!("{inner}*")
    } else {
        format!("{inner} *")
    }
}

fn function_name(
    index: &Index,
    d: DieRef,
    entry: &DebuggingInformationEntry<R>,
    pointer: Option<&str>,
) -> String {
    let ret = index
        .die_type(d.unit, entry)
        .map_or("void".to_owned(), |t| name(index, &TyRef::Die(t)));
    let mut params = Vec::new();
    if let Ok(mut tree) = index.units[d.unit].entries_tree(Some(d.offset))
        && let Ok(root) = tree.root()
    {
        let mut children = root.children();
        while let Ok(Some(child)) = children.next() {
            let e = child.entry();
            match e.tag() {
                constants::DW_TAG_formal_parameter => params.push(
                    index
                        .die_type(d.unit, e)
                        .map_or("?".to_owned(), |t| name(index, &TyRef::Die(t))),
                ),
                constants::DW_TAG_unspecified_parameters => params.push("...".into()),
                _ => {}
            }
        }
    }
    let params = if params.is_empty() {
        "void".to_owned()
    } else {
        params.join(", ")
    };
    match pointer {
        Some(p) => format!("{ret} {p}({params})"),
        None => format!("{ret} ({params})"),
    }
}

/// Whether a unit's language writes `struct x` rather than `x`.
fn is_c(index: &Index, unit: usize) -> bool {
    matches!(
        index.languages.get(unit).copied().flatten(),
        Some(constants::DW_LANG_C89)
            | Some(constants::DW_LANG_C99)
            | Some(constants::DW_LANG_C11)
            | Some(constants::DW_LANG_C17)
            | Some(constants::DW_LANG_C)
            | None
    )
}
