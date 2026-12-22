//! `monitor` commands: GDB passes the text through unchanged, and what they print goes
//! back to GDB's console.

use dseg_api::methods::core::{CoreHalt, CoreReset, CoreResume, ResetMode};
use dseg_api::methods::fault::FaultDiagnose;
use dseg_api::methods::lease::LeaseStatus;
use dseg_api::methods::session::SessionStatus;
use dseg_api::{Addr, Api, ApiError, ApiResult, Call};
use serde_json::Value;

use crate::Inner;

const HELP: &str = "\
monitor reset [halt|run|hold]  reset the target; halt (the default) stops it at the reset vector.
                               On an STM32N6, which a reset would lock out of debug, the program
                               GDB loaded into RAM starts again from its vector table instead
monitor halt                   halt the core
monitor go                     let the core run (GDB still thinks it is stopped)
monitor fault                  explain the fault the core is in: cause, faulting line, call stack
monitor status                 the session, its state and who controls it
monitor call METHOD [PARAMS]   make any debug API call, such as
                               monitor call rtt.read {\"max_lines\": 5}
                               (`dseg schema --list` lists the methods)
monitor help                   this list
GDB's own state (registers, stack) is refreshed at the next stop; after `monitor reset`
use `stepi` or `flushregs` to see the new state.";

/// Runs one monitor command and returns what it prints. `vector_table` is that of the
/// program GDB loaded into RAM, if it did: `monitor reset` starts it again from there on
/// chips that cannot be reset.
pub(crate) async fn run(
    inner: &Inner,
    command: &str,
    vector_table: Option<Addr>,
) -> ApiResult<String> {
    let command = command.trim();
    let (verb, rest) = command
        .split_once(char::is_whitespace)
        .map_or((command, ""), |(v, r)| (v, r.trim()));
    let session = Some(inner.session);
    match verb {
        "" | "help" => Ok(HELP.to_owned()),
        "reset" => {
            let mode = match rest {
                "" | "halt" | "init" => ResetMode::Halt,
                "run" => ResetMode::Run,
                "hold" => ResetMode::Hold,
                other => {
                    return Err(ApiError::invalid_params(format!(
                        "`monitor reset {other}`: say halt, run or hold"
                    )));
                }
            };
            Ok(inner
                .call(CoreReset {
                    session,
                    mode,
                    vector_table,
                })
                .await?
                .summary)
        }
        "halt" => Ok(inner
            .call(CoreHalt {
                session,
                core: Some(0),
            })
            .await?
            .summary),
        "go" | "resume" => Ok(inner
            .call(CoreResume {
                session,
                core: Some(0),
            })
            .await?
            .summary),
        "fault" => {
            let reply = inner
                .call(FaultDiagnose {
                    session,
                    core: Some(0),
                    backtrace: true,
                    rtt_lines: 5,
                })
                .await?;
            let d = reply.data;
            let mut out = reply.summary;
            for cause in &d.causes {
                out.push_str(&format!("\n  {}: {}", cause.code, cause.description));
            }
            if let Some(a) = &d.fault_address {
                out.push_str(&format!(
                    "\n  fault address {}{}",
                    a.address,
                    a.points_to
                        .as_ref()
                        .map_or(String::new(), |p| format!(" ({p})"))
                ));
            }
            if !d.backtrace.is_empty() {
                out.push_str("\ncall stack:");
                for f in &d.backtrace {
                    out.push_str(&format!("\n  #{} {}", f.index, f.location));
                }
            }
            if let Some(tail) = &d.rtt_tail
                && !tail.lines.is_empty()
            {
                out.push_str("\nlast RTT lines:");
                for line in &tail.lines {
                    out.push_str(&format!("\n  {}", line.text));
                }
            }
            Ok(out)
        }
        "status" => {
            let status = inner.call(SessionStatus { session }).await?;
            let lease = inner.call(LeaseStatus { session }).await?;
            Ok(format!("{}\n{}", status.summary, lease.summary))
        }
        "call" => {
            let (method, params) = rest
                .split_once(char::is_whitespace)
                .map_or((rest, ""), |(m, p)| (m, p.trim()));
            if method.is_empty() {
                return Err(ApiError::invalid_params(
                    "`monitor call` needs a method, such as `monitor call chip.info`",
                ));
            }
            let mut params: Value = if params.is_empty() {
                Value::Object(Default::default())
            } else {
                serde_json::from_str(params).map_err(|e| {
                    ApiError::invalid_params(format!(
                        "the parameters are not JSON ({e}); write them as an object, such as {{\"max_lines\": 5}}"
                    ))
                })?
            };
            // Calls about a session go to GDB's session unless they name another.
            if let Value::Object(object) = &mut params
                && !object.contains_key("session")
                && dseg_api::registry::find(method).is_some_and(takes_session)
            {
                object.insert("session".into(), serde_json::json!(inner.session));
            }
            let call = Call::json(inner.client.clone(), method, params)?;
            let answer = inner.api.call(call).await?;
            Ok(format_answer(&answer))
        }
        other => Err(ApiError::invalid_params(format!(
            "there is no monitor command `{other}`; `monitor help` lists them"
        ))),
    }
}

/// Whether a method's parameters have a `session` member.
fn takes_session(method: &dseg_api::MethodInfo) -> bool {
    dseg_api::schema::inline(method.params_schema)
        .get("properties")
        .and_then(Value::as_object)
        .is_some_and(|p| p.contains_key("session"))
}

/// An answer as text: the summary, then the method's own fields as JSON.
fn format_answer(answer: &Value) -> String {
    let mut out = answer
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if let Value::Object(object) = answer {
        let data: serde_json::Map<String, Value> = object
            .iter()
            .filter(|(k, _)| !matches!(k.as_str(), "summary" | "state" | "next"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if !data.is_empty() {
            out.push('\n');
            out.push_str(&serde_json::to_string_pretty(&Value::Object(data)).unwrap_or_default());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_methods_are_recognised() {
        let open = dseg_api::registry::find("mem.read").unwrap();
        assert!(takes_session(open));
        let probes = dseg_api::registry::find("probe.list").unwrap();
        assert!(!takes_session(probes));
    }

    #[test]
    fn answers_print_summary_then_data() {
        let text = format_answer(&serde_json::json!({
            "summary": "2 lines.",
            "lines": [1, 2],
            "state": {"run": "halted"},
            "next": [],
        }));
        assert!(text.starts_with("2 lines.\n{"));
        assert!(text.contains("\"lines\""));
        assert!(!text.contains("halted"));
    }
}
