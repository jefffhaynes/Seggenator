//! Conditions on variable values, for conditional breakpoints ("speed > 100") and for
//! run_until's variable tests.

use dseg_api::error::{ApiError, ApiResult};
use serde_json::Value;

/// A comparison operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// `expression`, or `expression <op> value`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Condition {
    pub expression: String,
    pub test: Option<(Op, Value)>,
}

impl Condition {
    /// Parses "g_motor.speed > 100", "state == RUNNING", "fault_flag" (true when non-zero).
    pub fn parse(text: &str) -> ApiResult<Condition> {
        let ops = [
            ("==", Op::Eq),
            ("!=", Op::Ne),
            ("<=", Op::Le),
            (">=", Op::Ge),
            ("<", Op::Lt),
            (">", Op::Gt),
        ];
        // The operator outside brackets and not part of "->".
        let bytes = text.as_bytes();
        let mut depth = 0i32;
        let mut found = None;
        let mut i = 0;
        while i < bytes.len() {
            // Compared as bytes: `i` can be inside a character of more than one byte.
            match bytes[i] {
                b'[' | b'(' => depth += 1,
                b']' | b')' => depth -= 1,
                b'"' => break,
                _ if depth == 0 => {
                    if let Some((sym, op)) = ops
                        .iter()
                        .find(|(s, _)| bytes[i..].starts_with(s.as_bytes()))
                    {
                        let arrow = *sym == ">" && i > 0 && bytes[i - 1] == b'-';
                        if !arrow {
                            found = Some((i, sym.len(), *op));
                            break;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
        let bad = |why: &str| {
            ApiError::invalid_params(format!("condition {text:?} {why}")).hint(
                "Write a variable expression, optionally compared with a value: \"g_motor.speed > 100\", \"state == RUNNING\", \"error_count != 0\".",
            )
        };
        let Some((at, len, op)) = found else {
            let expression = text.trim();
            if expression.is_empty() {
                return Err(bad("is empty"));
            }
            return Ok(Condition {
                expression: expression.to_owned(),
                test: None,
            });
        };
        let expression = text[..at].trim();
        let rhs = text[at + len..].trim();
        if expression.is_empty() || rhs.is_empty() {
            return Err(bad("needs something on both sides of the comparison"));
        }
        Ok(Condition {
            expression: expression.to_owned(),
            test: Some((op, literal(rhs))),
        })
    }

    /// Whether a value, as var.inspect reports it, satisfies the condition.
    pub fn holds(&self, value: &Value) -> bool {
        match &self.test {
            None => number(value).is_some_and(|n| n != 0.0) || value == &Value::Bool(true),
            Some((op, rhs)) => compare(value, *op, rhs),
        }
    }
}

/// A literal as written in a condition: a number, true/false, a quoted string or a name.
fn literal(text: &str) -> Value {
    if let Some(n) = parse_number(text) {
        return serde_json::json!(n);
    }
    match text {
        "true" => return Value::Bool(true),
        "false" => return Value::Bool(false),
        _ => {}
    }
    let unquoted = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text);
    Value::String(unquoted.to_owned())
}

fn parse_number(text: &str) -> Option<f64> {
    let t = text.trim().replace('_', "");
    let (negative, t) = match t.strip_prefix('-') {
        Some(rest) => (true, rest.to_owned()),
        None => (false, t),
    };
    let n = if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()? as f64
    } else {
        t.trim_end_matches(['u', 'U', 'l', 'L', 'f', 'F'])
            .parse::<f64>()
            .ok()?
    };
    Some(if negative { -n } else { n })
}

/// A value's number: plain numbers, booleans, enums shown as "NAME (3)", pointers shown as
/// "0x20000004 <g_motor+4>", and chars shown as "65 'A'".
pub(crate) fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::String(s) => {
            if let Some(n) = parse_number(s) {
                return Some(n);
            }
            if let (Some(open), true) = (s.rfind('('), s.ends_with(')'))
                && let Some(n) = parse_number(&s[open + 1..s.len() - 1])
            {
                return Some(n);
            }
            parse_number(s.split_whitespace().next()?)
        }
        _ => None,
    }
}

/// The enum name of a value shown as "NAME (3)".
fn name(value: &Value) -> Option<&str> {
    let s = value.as_str()?;
    Some(s.split(" (").next().unwrap_or(s).trim())
}

/// Compares a target value with a literal.
pub(crate) fn compare(value: &Value, op: Op, rhs: &Value) -> bool {
    if let (Some(a), Some(b)) = (number(value), number(rhs)) {
        return match op {
            Op::Eq => a == b,
            Op::Ne => a != b,
            Op::Lt => a < b,
            Op::Le => a <= b,
            Op::Gt => a > b,
            Op::Ge => a >= b,
        };
    }
    let same = match rhs {
        Value::String(r) => name(value) == Some(r.as_str()) || value.as_str() == Some(r.as_str()),
        other => value == other,
    };
    match op {
        Op::Eq => same,
        Op::Ne => !same,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn conditions_parse_and_compare() {
        let c = Condition::parse("g_motor.speed > 100").unwrap();
        assert_eq!(c.expression, "g_motor.speed");
        assert!(c.holds(&json!(101)));
        assert!(!c.holds(&json!(100)));

        let c = Condition::parse("m->state == RUNNING").unwrap();
        assert_eq!(c.expression, "m->state");
        assert!(c.holds(&json!("RUNNING (2)")));
        assert!(!c.holds(&json!("IDLE (0)")));
        assert!(
            Condition::parse("m->state == 2")
                .unwrap()
                .holds(&json!("RUNNING (2)"))
        );

        let c = Condition::parse("buf[i] != 0x0a").unwrap();
        assert_eq!(c.expression, "buf[i]");
        assert!(c.holds(&json!(11)));

        let c = Condition::parse("fault_flag").unwrap();
        assert!(c.holds(&json!(1)) && !c.holds(&json!(0)) && c.holds(&json!(true)));

        assert!(Condition::parse("x >").is_err());
        assert!(Condition::parse(" ").is_err());
        assert_eq!(number(&json!("0x20000004 <g_motor+4>")), Some(536870916.0));
        assert!(Condition::parse("t <= -1.5").unwrap().holds(&json!(-2.0)));
    }
    #[test]
    fn conditions_may_hold_characters_outside_ascii() {
        let c = Condition::parse("größe > 100").unwrap();
        assert_eq!(c.expression, "größe");
        assert!(c.holds(&json!(101)) && !c.holds(&json!(99)));

        let c = Condition::parse("état == PRÊT").unwrap();
        assert_eq!(c.expression, "état");
        assert!(c.holds(&json!("PRÊT (1)")) && !c.holds(&json!("ARRÊT (0)")));

        let c = Condition::parse("データ").unwrap();
        assert_eq!((c.expression.as_str(), c.test), ("データ", None));
    }
}
