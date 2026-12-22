//! The MCP tools: each is one API method, named the way a firmware engineer thinks.
//!
//! The default toolset holds the task-level tools, about 30 of them. The full toolset adds
//! every other API method under its own name with `.` replaced by `_`, for agents that need
//! raw access; it is opt-in so it does not crowd the tool list.

use std::sync::Arc;

use dseg_api::{MethodInfo, Tier, registry};
use rmcp::model::{JsonObject, Tool, ToolAnnotations};
use serde_json::Value;

/// Which tools the server offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Toolset {
    /// The task-level tools.
    #[default]
    Task,
    /// The task-level tools plus every other API method.
    Full,
}

/// A task-level tool: its name, the method it calls, and a title for people.
#[derive(Clone, Copy, Debug)]
pub struct ToolDef {
    /// Tool name.
    pub name: &'static str,
    /// API method it calls.
    pub method: &'static str,
    /// Short title for people.
    pub title: &'static str,
}

/// The task-level tools, in the order clients list them.
pub const TASK_TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "probes_list",
        method: "probe.list",
        title: "List probes",
    },
    ToolDef {
        name: "session_open",
        method: "session.open",
        title: "Open a session",
    },
    ToolDef {
        name: "status",
        method: "session.status",
        title: "Session status",
    },
    ToolDef {
        name: "chip_info",
        method: "chip.info",
        title: "Chip and memory map",
    },
    ToolDef {
        name: "load_image",
        method: "session.load_image",
        title: "Load firmware symbols",
    },
    ToolDef {
        name: "flash",
        method: "flash.program",
        title: "Flash firmware",
    },
    ToolDef {
        name: "erase_flash",
        method: "flash.erase",
        title: "Erase flash",
    },
    ToolDef {
        name: "run_until",
        method: "core.run_until",
        title: "Run until something happens",
    },
    ToolDef {
        name: "diagnose_fault",
        method: "fault.diagnose",
        title: "Diagnose a fault",
    },
    ToolDef {
        name: "inspect",
        method: "var.inspect",
        title: "Inspect a variable",
    },
    ToolDef {
        name: "backtrace",
        method: "core.backtrace",
        title: "Call stack",
    },
    ToolDef {
        name: "registers",
        method: "core.registers",
        title: "Core registers",
    },
    ToolDef {
        name: "halt",
        method: "core.halt",
        title: "Halt",
    },
    ToolDef {
        name: "resume",
        method: "core.resume",
        title: "Resume",
    },
    ToolDef {
        name: "step",
        method: "core.step",
        title: "Step",
    },
    ToolDef {
        name: "reset",
        method: "core.reset",
        title: "Reset",
    },
    ToolDef {
        name: "breakpoint_set",
        method: "breakpoint.set",
        title: "Set a breakpoint",
    },
    ToolDef {
        name: "breakpoint_clear",
        method: "breakpoint.clear",
        title: "Clear breakpoints",
    },
    ToolDef {
        name: "set_variable",
        method: "var.set",
        title: "Set a variable",
    },
    ToolDef {
        name: "memory_read",
        method: "mem.read",
        title: "Read memory",
    },
    ToolDef {
        name: "memory_write",
        method: "mem.write",
        title: "Write memory",
    },
    ToolDef {
        name: "symbol_lookup",
        method: "sym.lookup",
        title: "Find symbols",
    },
    ToolDef {
        name: "rtt_read",
        method: "rtt.read",
        title: "Read RTT logs",
    },
    ToolDef {
        name: "rtt_query",
        method: "rtt.query",
        title: "Search RTT logs",
    },
    ToolDef {
        name: "rtt_summary",
        method: "rtt.summary",
        title: "RTT activity",
    },
    ToolDef {
        name: "rtt_send",
        method: "rtt.send",
        title: "Send RTT input",
    },
    ToolDef {
        name: "wait_event",
        method: "events.wait",
        title: "Wait for an event",
    },
    ToolDef {
        name: "job_wait",
        method: "job.wait",
        title: "Wait for a job",
    },
    ToolDef {
        name: "record_query",
        method: "record.query",
        title: "Search the journal",
    },
    ToolDef {
        name: "session_close",
        method: "session.close",
        title: "Close a session",
    },
];

/// Methods never offered as tools: connection plumbing, and granting confirmations, which
/// only a person may do.
const NEVER_TOOLS: &[&str] = &["client.hello", "confirm.grant"];

/// A resolved tool: definition plus its method's registry entry.
#[derive(Clone, Debug)]
pub struct ResolvedTool {
    /// Tool name.
    pub name: String,
    /// The method's registry entry.
    pub method: &'static MethodInfo,
    /// The rmcp tool description sent to clients.
    pub tool: Tool,
}

/// Builds the tools of `toolset`.
pub fn build(toolset: Toolset) -> Vec<ResolvedTool> {
    let mut out = Vec::new();
    for def in TASK_TOOLS {
        let method = registry::find(def.method)
            .unwrap_or_else(|| panic!("tool {} names unknown method {}", def.name, def.method));
        out.push(resolve(def.name.to_owned(), def.title.to_owned(), method));
    }
    if toolset == Toolset::Full {
        for method in registry::METHODS {
            if NEVER_TOOLS.contains(&method.name)
                || TASK_TOOLS.iter().any(|t| t.method == method.name)
            {
                continue;
            }
            out.push(resolve(
                method.name.replace('.', "_"),
                method.summary.to_owned(),
                method,
            ));
        }
    }
    out
}

fn resolve(name: String, title: String, method: &'static MethodInfo) -> ResolvedTool {
    let description = describe(method);
    let mut input = object(dseg_api::schema::inline(method.params_schema).to_value());
    input.remove("description");
    let output = object(compact(
        &dseg_api::schema::inline(method.result_schema).to_value(),
        0,
    ));

    let annotations = ToolAnnotations::with_title(title.clone())
        .read_only(method.tier == Tier::Observe)
        .destructive(method.tier >= Tier::Write)
        .idempotent(method.idempotent)
        .open_world(false);
    let tool = Tool::new(name.clone(), description, Arc::new(input))
        .with_title(title)
        .with_raw_output_schema(Arc::new(output))
        .with_annotations(annotations);
    ResolvedTool { name, method, tool }
}

/// The tool description: the method's own description, plus what its tier means when it
/// changes the target.
fn describe(method: &MethodInfo) -> String {
    let mut text = method.description();
    match method.tier {
        Tier::Observe => {}
        Tier::Control => text.push_str(" Changes run state or RAM; journaled."),
        Tier::Write => text.push_str(" Changes flash; journaled."),
        Tier::Irreversible => {
            text.push_str(" Cannot be undone: a person must confirm each call before it runs.")
        }
    }
    text
}

fn object(value: Value) -> JsonObject {
    match value {
        Value::Object(o) => o,
        other => {
            let mut o = JsonObject::new();
            o.insert("anyOf".into(), Value::Array(vec![other]));
            o
        }
    }
}

/// The output schema as clients get it: the result's structure two levels deep, without
/// descriptions. The full result schemas run to several kilobytes each, mostly the shared
/// state block; clients that show output schemas to a model would spend its context on
/// them. The API document (`dseg schema`) has the full schemas.
fn compact(schema: &Value, depth: usize) -> Value {
    let Value::Object(s) = schema else {
        return schema.clone();
    };
    // `anyOf: [X, null]` is how optional members are written; keep X and allow null.
    if let Some(Value::Array(any)) = s.get("anyOf") {
        let non_null: Vec<&Value> = any
            .iter()
            .filter(|v| v.get("type") != Some(&Value::from("null")))
            .collect();
        if non_null.len() == 1 && any.len() == 2 {
            let mut inner = compact(non_null[0], depth);
            if let Some(Value::Object(o)) = Some(&mut inner) {
                match o.get("type").cloned() {
                    Some(Value::String(t)) => {
                        o.insert("type".into(), Value::Array(vec![t.into(), "null".into()]));
                    }
                    Some(Value::Array(mut ts)) if !ts.contains(&Value::from("null")) => {
                        ts.push("null".into());
                        o.insert("type".into(), Value::Array(ts));
                    }
                    Some(_) => {}
                    None => return Value::Object(JsonObject::new()),
                }
            }
            return inner;
        }
    }
    let mut out = JsonObject::new();
    if let Some(t) = s.get("type") {
        out.insert("type".into(), t.clone());
    }
    if let Some(e) = s.get("enum") {
        out.insert("enum".into(), e.clone());
    }
    let is_object = s.get("type") == Some(&Value::from("object")) || s.contains_key("properties");
    if is_object {
        out.insert("type".into(), Value::from("object"));
        if depth < 2 {
            if let Some(Value::Object(props)) = s.get("properties") {
                let props: JsonObject = props
                    .iter()
                    .map(|(k, v)| (k.clone(), compact(v, depth + 1)))
                    .collect();
                out.insert("properties".into(), Value::Object(props));
            }
            if let Some(required) = s.get("required") {
                out.insert("required".into(), required.clone());
            }
        }
    } else if let Some(items) = s.get("items") {
        if depth < 2 {
            out.insert("items".into(), compact(items, depth + 1));
        }
    } else if !out.contains_key("type") && !out.contains_key("enum") {
        // oneOf, anyOf and the like: any value of that shape is accepted.
        return Value::Object(JsonObject::new());
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn task_tools_resolve_and_have_unique_valid_names() {
        for toolset in [Toolset::Task, Toolset::Full] {
            let tools = build(toolset);
            let mut names = HashSet::new();
            for t in &tools {
                assert!(names.insert(t.name.clone()), "duplicate tool {}", t.name);
                assert!(
                    t.name.len() <= 64
                        && t.name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_'),
                    "bad tool name {}",
                    t.name
                );
                assert_eq!(
                    t.tool.input_schema.get("type").and_then(Value::as_str),
                    Some("object")
                );
            }
        }
        assert!(
            build(Toolset::Task).len() <= 30,
            "keep the default tool list short"
        );
        assert!(
            build(Toolset::Full)
                .iter()
                .all(|t| t.method.name != "confirm.grant")
        );
    }

    #[test]
    fn annotations_follow_tiers() {
        let tools = build(Toolset::Task);
        let get = |n: &str| {
            tools
                .iter()
                .find(|t| t.name == n)
                .unwrap()
                .tool
                .annotations
                .clone()
                .unwrap()
        };
        assert_eq!(get("inspect").read_only_hint, Some(true));
        assert_eq!(get("halt").read_only_hint, Some(false));
        assert_eq!(get("halt").destructive_hint, Some(false));
        assert_eq!(get("flash").destructive_hint, Some(true));
        assert_eq!(get("erase_flash").destructive_hint, Some(true));
    }
}

#[cfg(test)]
mod size {
    #[test]
    #[ignore = "prints the size of the tool list"]
    fn print_tool_list_size() {
        let tools = super::build(super::Toolset::Task);
        let all: Vec<_> = tools.iter().map(|t| &t.tool).collect();
        let json = serde_json::to_string(&all).unwrap();
        let inputs: usize = tools
            .iter()
            .map(|t| serde_json::to_string(&t.tool.input_schema).unwrap().len())
            .sum();
        let outputs: usize = tools
            .iter()
            .map(|t| serde_json::to_string(&t.tool.output_schema).unwrap().len())
            .sum();
        eprintln!(
            "tools {} bytes total, inputs {inputs}, outputs {outputs}",
            json.len()
        );
    }
}
