//! JSON Schema for the whole API, generated from the Rust types.
//!
//! The checked-in `schema/dseg-api.schema.json` is this module's output. A test fails when
//! it is out of date; regenerate it with `cargo run -p dseg-cli -- schema >
//! crates/dseg-api/schema/dseg-api.schema.json` or `UPDATE_SCHEMA=1 cargo test -p dseg-api`.

use schemars::generate::SchemaSettings;
use schemars::transform::{RecursiveTransform, Transform};
use schemars::{Schema, SchemaGenerator};
use serde_json::{Map, Value, json};

use crate::error::ErrorKind;
use crate::registry::METHODS;
use crate::tier::Tier;

/// A generator that inlines every subschema, for self-contained schemas such as MCP tool
/// input and output schemas.
pub fn inline_generator() -> SchemaGenerator {
    SchemaSettings::draft2020_12()
        .with(|s| {
            s.inline_subschemas = true;
            s.meta_schema = None;
        })
        .with_transform(RecursiveTransform(unwrap_description))
        .into_generator()
}

/// A generator that shares definitions under `$defs`, for the API document.
pub fn shared_generator() -> SchemaGenerator {
    SchemaSettings::draft2020_12()
        .with_transform(RecursiveTransform(unwrap_description))
        .into_generator()
}

/// Joins the hard-wrapped lines of a doc comment into paragraphs, so descriptions read as
/// prose: single line breaks become spaces, blank lines stay.
fn unwrap_description(schema: &mut Schema) {
    let Some(Value::String(text)) = schema.get_mut("description") else {
        return;
    };
    let paragraphs: Vec<String> = text
        .split("\n\n")
        .map(|p| p.lines().map(str::trim).collect::<Vec<_>>().join(" "))
        .collect();
    *text = paragraphs.join("\n\n");
}

/// A self-contained schema from one of [`crate::MethodInfo`]'s schema functions, with every
/// subschema inlined and descriptions unwrapped into prose.
pub fn inline(schema_fn: fn(&mut SchemaGenerator) -> Schema) -> Schema {
    let mut schema = schema_fn(&mut inline_generator());
    RecursiveTransform(unwrap_description).transform(&mut schema);
    schema
}

/// The API document: every method with its tier, description, parameter and result
/// schemas, the error kinds, and the tiers.
pub fn document() -> Value {
    let mut generator = shared_generator();
    let methods: Vec<Value> = METHODS
        .iter()
        .map(|m| {
            json!({
                "name": m.name,
                "tier": m.tier,
                "summary": m.summary,
                "description": m.description(),
                "idempotent": m.idempotent,
                "params": (m.params_schema)(&mut generator).to_value(),
                "result": (m.result_schema)(&mut generator).to_value(),
            })
        })
        .collect();
    let errors: Vec<Value> = ErrorKind::ALL
        .iter()
        .map(|k| json!({"kind": k, "code": k.code(), "retryable": k.retryable()}))
        .collect();
    let tiers: Vec<Value> = Tier::ALL
        .iter()
        .map(|t| json!({"tier": t, "meaning": t.meaning()}))
        .collect();
    let defs: Map<String, Value> = generator.take_definitions(true);
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "dseg API",
        "api_version": crate::API_VERSION,
        "transport": "JSON-RPC 2.0. Requests carry optional per-call metadata as params._meta: {idempotency_key, confirmation}. Errors carry {kind, hint, next, retryable, details} in error.data.",
        "tiers": tiers,
        "errors": errors,
        "methods": methods,
        "$defs": defs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHECKED_IN: &str = include_str!("../schema/dseg-api.schema.json");

    #[test]
    fn checked_in_schema_is_current() {
        let current = serde_json::to_string_pretty(&document()).unwrap() + "\n";
        if std::env::var_os("UPDATE_SCHEMA").is_some() {
            let path = concat!(env!("CARGO_MANIFEST_DIR"), "/schema/dseg-api.schema.json");
            std::fs::write(path, &current).unwrap();
            return;
        }
        assert!(
            current == CHECKED_IN,
            "schema/dseg-api.schema.json is out of date; run UPDATE_SCHEMA=1 cargo test -p dseg-api"
        );
    }

    #[test]
    fn inline_schemas_have_no_refs() {
        for m in METHODS {
            let s = serde_json::to_string(&inline(m.params_schema)).unwrap();
            assert!(!s.contains("$ref"), "{} params schema has a $ref", m.name);
            let s = serde_json::to_string(&inline(m.result_schema)).unwrap();
            assert!(!s.contains("$ref"), "{} result schema has a $ref", m.name);
        }
    }
}
