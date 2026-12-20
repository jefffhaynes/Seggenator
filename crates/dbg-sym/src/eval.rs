//! Evaluating DWARF location expressions against a frame's registers and memory.

use gimli::{AttributeValue, EvaluationResult, Expression, Location, Reader, Value};

use crate::index::Index;
use crate::{Memory, R, Registers};

/// Where a value is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Loc {
    /// In target memory.
    Memory(u64),
    /// In a register, by DWARF number.
    Register(u16),
    /// Known value with no location (a constant, or computed by the compiler).
    Value(Vec<u8>),
    /// Not available here, and why.
    Unavailable(String),
}

/// What an expression may need from the frame it is evaluated in.
pub(crate) struct FrameInputs<'a> {
    pub regs: Option<&'a Registers>,
    pub frame_base: Option<u64>,
    pub cfa: Option<u64>,
}

pub(crate) fn read_word(mem: &mut dyn Memory, address: u64, size: usize) -> Result<u64, String> {
    let mut buf = [0u8; 8];
    let size = size.clamp(1, 8);
    mem.read(address, &mut buf[..size])?;
    Ok(u64::from_le_bytes(buf))
}

/// Evaluates a location expression of unit `u` to a location.
pub(crate) fn evaluate(
    index: &Index,
    u: usize,
    expr: Expression<R>,
    inputs: &FrameInputs<'_>,
    mem: &mut dyn Memory,
    size: Option<u64>,
) -> Loc {
    let unit = &index.units[u];
    let mut eval = expr.evaluation(unit.encoding());
    let mut result = eval.evaluate();
    for _ in 0..256 {
        let step = match result {
            Err(e) => return Loc::Unavailable(format!("unreadable location: {e}")),
            Ok(EvaluationResult::Complete) => break,
            Ok(EvaluationResult::RequiresMemory { address, size, .. }) => {
                match read_word(mem, address, usize::from(size)) {
                    Ok(v) => eval.resume_with_memory(Value::Generic(v)),
                    Err(e) => return Loc::Unavailable(e),
                }
            }
            Ok(EvaluationResult::RequiresRegister { register, .. }) => {
                match inputs.regs.and_then(|r| r.dwarf(register.0)) {
                    Some(v) => eval.resume_with_register(Value::Generic(v)),
                    None => {
                        return Loc::Unavailable(format!(
                            "{} is not known in this frame",
                            Registers::dwarf_name(register.0)
                        ));
                    }
                }
            }
            Ok(EvaluationResult::RequiresFrameBase) => match inputs.frame_base {
                Some(base) => eval.resume_with_frame_base(base),
                None => return Loc::Unavailable("the frame base is not known".into()),
            },
            Ok(EvaluationResult::RequiresCallFrameCfa) => match inputs.cfa {
                Some(cfa) => eval.resume_with_call_frame_cfa(cfa),
                None => return Loc::Unavailable("the call frame address is not known".into()),
            },
            Ok(EvaluationResult::RequiresRelocatedAddress(a)) => {
                eval.resume_with_relocated_address(a)
            }
            Ok(EvaluationResult::RequiresIndexedAddress { index: i, .. }) => {
                match index.dwarf.address(unit, i) {
                    Ok(a) => eval.resume_with_indexed_address(a),
                    Err(e) => return Loc::Unavailable(format!("unreadable address index: {e}")),
                }
            }
            Ok(EvaluationResult::RequiresBaseType(offset)) => {
                match gimli::ValueType::from_entry(&match unit.entry(offset) {
                    Ok(e) => e,
                    Err(e) => return Loc::Unavailable(e.to_string()),
                }) {
                    Ok(Some(t)) => eval.resume_with_base_type(t),
                    _ => return Loc::Unavailable("unsupported base type in location".into()),
                }
            }
            Ok(EvaluationResult::RequiresEntryValue(_))
            | Ok(EvaluationResult::RequiresParameterRef(_)) => {
                return Loc::Unavailable(
                    "optimized out: the value is only known at function entry".into(),
                );
            }
            Ok(_) => return Loc::Unavailable("unsupported location expression".into()),
        };
        result = step;
    }
    let pieces = eval.result();
    match pieces.as_slice() {
        [] => Loc::Unavailable("optimized out".into()),
        [piece] if piece.size_in_bits.is_none() || pieces.len() == 1 => {
            single(index, &piece.location, inputs, size)
        }
        _ => {
            // A value split over several places: gather the bytes.
            let mut bytes = Vec::new();
            for piece in &pieces {
                let bits = piece.size_in_bits.unwrap_or(32);
                let n = bits.div_ceil(8) as usize;
                let chunk = match single(index, &piece.location, inputs, Some(n as u64)) {
                    Loc::Value(v) => v,
                    Loc::Register(r) => match inputs.regs.and_then(|regs| regs.dwarf(r)) {
                        Some(v) => v.to_le_bytes()[..n.min(8)].to_vec(),
                        None => return Loc::Unavailable("part of it is optimized out".into()),
                    },
                    Loc::Memory(address) => {
                        let mut buf = vec![0; n];
                        if let Err(e) = mem.read(address, &mut buf) {
                            return Loc::Unavailable(e);
                        }
                        buf
                    }
                    Loc::Unavailable(_) => {
                        return Loc::Unavailable("part of it is optimized out".into());
                    }
                };
                bytes.extend_from_slice(&chunk[..n.min(chunk.len())]);
            }
            Loc::Value(bytes)
        }
    }
}

fn single(
    index: &Index,
    location: &Location<R>,
    inputs: &FrameInputs<'_>,
    size: Option<u64>,
) -> Loc {
    let _ = (index, inputs);
    match location {
        Location::Empty => Loc::Unavailable("optimized out".into()),
        Location::Register { register } => Loc::Register(register.0),
        Location::Address { address } => Loc::Memory(*address),
        Location::Value { value } => {
            let raw = match *value {
                Value::Generic(v) | Value::U64(v) => v,
                Value::I8(v) => v as u64,
                Value::U8(v) => u64::from(v),
                Value::I16(v) => v as u64,
                Value::U16(v) => u64::from(v),
                Value::I32(v) => v as u64,
                Value::U32(v) => u64::from(v),
                Value::I64(v) => v as u64,
                Value::F32(v) => u64::from(v.to_bits()),
                Value::F64(v) => v.to_bits(),
            };
            let n = size.unwrap_or(4).clamp(1, 8) as usize;
            Loc::Value(raw.to_le_bytes()[..n].to_vec())
        }
        Location::Bytes { value } => {
            Loc::Value(value.to_slice().map(|b| b.to_vec()).unwrap_or_default())
        }
        Location::ImplicitPointer { .. } => {
            Loc::Unavailable("optimized out: a pointer to a value with no address".into())
        }
    }
}

/// Evaluates a `DW_AT_location` or `DW_AT_frame_base` attribute at `pc`, following
/// location lists.
pub(crate) fn attr_location(
    index: &Index,
    u: usize,
    value: AttributeValue<R>,
    pc: u64,
    inputs: &FrameInputs<'_>,
    mem: &mut dyn Memory,
    size: Option<u64>,
) -> Loc {
    let unit = &index.units[u];
    if let AttributeValue::Exprloc(expr) = value {
        return evaluate(index, u, expr, inputs, mem, size);
    }
    let Ok(Some(offset)) = index.dwarf.attr_locations_offset(unit, value) else {
        return Loc::Unavailable("optimized out".into());
    };
    let Ok(mut list) = index.dwarf.locations(unit, offset) else {
        return Loc::Unavailable("unreadable location list".into());
    };
    while let Ok(Some(entry)) = list.next() {
        if entry.range.begin <= pc && pc < entry.range.end {
            return evaluate(index, u, entry.data, inputs, mem, size);
        }
    }
    Loc::Unavailable("optimized out at this point of the program".into())
}

/// A constant value attribute (`DW_AT_const_value`) as bytes.
pub(crate) fn const_value(value: AttributeValue<R>, size: Option<u64>) -> Option<Vec<u8>> {
    let n = size.unwrap_or(4).clamp(1, 8) as usize;
    match value {
        AttributeValue::Block(b) => b.to_slice().ok().map(|s| s.to_vec()),
        AttributeValue::Sdata(v) => Some(v.to_le_bytes()[..n].to_vec()),
        AttributeValue::Udata(v) => Some(v.to_le_bytes()[..n].to_vec()),
        AttributeValue::Data1(v) => Some(u64::from(v).to_le_bytes()[..n].to_vec()),
        AttributeValue::Data2(v) => Some(u64::from(v).to_le_bytes()[..n].to_vec()),
        AttributeValue::Data4(v) => Some(u64::from(v).to_le_bytes()[..n].to_vec()),
        AttributeValue::Data8(v) => Some(v.to_le_bytes()[..n].to_vec()),
        _ => None,
    }
}
