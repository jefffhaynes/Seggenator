//! The MCP server against a small in-process API, through a real rmcp client, on both the
//! legacy (2025-11-25, initialize handshake) and current (2026-07-28, stateless) protocols.

use std::sync::{Arc, Mutex};

use dseg_api::methods::confirm::{ConfirmDecision, ConfirmGrant, ConfirmationRequest};
use dseg_api::methods::mem::{MemWrite, MemWritten};
use dseg_api::methods::probe::{ProbeInfo, ProbeList, Probes};
use dseg_api::methods::resource::{ResourceRead, ResourceSlice};
use dseg_api::methods::session::{SessionList, Sessions};
use dseg_api::{
    Addr, ApiError, ClientKind, ConfirmationHandle, Ctx, ErrorKind, Next, ProbeHandle, Reply,
    Router, Tier,
};
use dseg_mcp::{McpServer, Toolset};
use rmcp::model::{
    CallToolRequestParams, ClientCapabilities, ClientConfig, ElicitRequestParams, ElicitResult,
    ElicitationAction, GetPromptRequestParams, Implementation, ProtocolVersion,
    ReadResourceRequestParams,
};
use rmcp::service::{RequestContext, RunningService};
use rmcp::{
    ClientHandler, ClientLifecycleMode, ClientServiceExt, ErrorData, RoleClient, ServiceExt,
};
use serde_json::{Value, json};

/// What the fake API saw.
#[derive(Default)]
struct Seen {
    grants: Vec<(String, ClientKind, bool)>,
    writes: Vec<u64>,
    callers: Vec<String>,
}

type State = Arc<Mutex<Seen>>;

const GUARDED: u64 = 0x1FFF_C000;

fn api(state: State) -> Router<State> {
    Router::new(state)
        .route(|s: State, ctx: Ctx, _: ProbeList| async move {
            s.lock().unwrap().callers.push(ctx.client.name.clone());
            Ok(Reply::new(
                "1 probe: sim-1, VTREF 3.30 V.",
                Probes {
                    probes: vec![ProbeInfo {
                        probe: ProbeHandle::new("sim-1"),
                        name: "simulated probe".into(),
                        serial: "sim-1".into(),
                        kind: "sim".into(),
                        firmware: None,
                        vtref_v: Some(3.3),
                        capabilities: vec!["swd".into()],
                        session: None,
                        note: None,
                    }],
                },
            )
            .next(Next::new(
                "session.open",
                json!({"probe": "probe:sim-1"}),
                "attach to it",
            ))
            .next(Next::new(
                "confirm.list",
                json!({}),
                "not a tool, so dropped",
            )))
        })
        .route(|_: State, _: Ctx, _: SessionList| async move {
            Ok(Reply::new("No sessions.", Sessions { sessions: vec![] }))
        })
        .route(|s: State, ctx: Ctx, p: MemWrite| async move {
            if p.address.0 == GUARDED && ctx.meta.confirmation != Some(ConfirmationHandle(12)) {
                let request = ConfirmationRequest {
                    confirmation: ConfirmationHandle(12),
                    prompt: "This writes the option bytes. The chip may never be debuggable again."
                        .into(),
                    method: "mem.write".into(),
                    tier: Tier::Irreversible,
                    session: None,
                    expires_in_s: 120,
                };
                return Err(ApiError::new(
                    ErrorKind::ConfirmationRequired,
                    "A person must confirm this write.",
                )
                .details(serde_json::to_value(request).unwrap()));
            }
            s.lock().unwrap().writes.push(p.address.0);
            Ok(Reply::new(
                "Wrote 4 bytes.",
                MemWritten {
                    address: p.address,
                    length: 4,
                    verified: Some(true),
                },
            ))
        })
        .route(|s: State, ctx: Ctx, p: ConfirmGrant| async move {
            if ctx.client.kind != ClientKind::Person {
                return Err(ApiError::new(
                    ErrorKind::PolicyDenied,
                    "Only a person can grant this.",
                ));
            }
            s.lock()
                .unwrap()
                .grants
                .push((p.confirmation.to_string(), ctx.client.kind, !p.refuse));
            Ok(Reply::new(
                "Granted.",
                ConfirmDecision {
                    confirmation: p.confirmation,
                    granted: !p.refuse,
                    method: "mem.write".into(),
                    params: json!({}),
                },
            ))
        })
        .route(|_: State, _: Ctx, p: ResourceRead| async move {
            if p.uri != "dseg://ses/1/chip" {
                return Err(ApiError::not_found("No such resource."));
            }
            Ok(Reply::new(
                "Chip.",
                ResourceSlice {
                    uri: p.uri,
                    mime_type: "application/json".into(),
                    text: "{\"name\":\"sim\"}".into(),
                    more: None,
                },
            ))
        })
}

/// A client that answers confirmation elicitations with `accept`.
#[derive(Clone)]
struct TestClient {
    version: ProtocolVersion,
    elicitation: bool,
    accept: bool,
    asked: Arc<Mutex<Vec<String>>>,
}

impl ClientHandler for TestClient {
    fn get_info(&self) -> ClientConfig {
        let caps = if self.elicitation {
            ClientCapabilities::builder().enable_elicitation().build()
        } else {
            ClientCapabilities::default()
        };
        ClientConfig::new(caps, Implementation::new("test-agent", "1.0.0"))
            .with_protocol_version(self.version.clone())
    }

    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _context: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        if let ElicitRequestParams::FormElicitationParams { message, .. } = request {
            self.asked.lock().unwrap().push(message);
        }
        Ok(if self.accept {
            ElicitResult::new(ElicitationAction::Accept).with_content(json!({"confirm": true}))
        } else {
            ElicitResult::new(ElicitationAction::Decline)
        })
    }
}

struct Pair {
    client: RunningService<RoleClient, TestClient>,
    state: State,
    asked: Arc<Mutex<Vec<String>>>,
}

async fn connect(version: ProtocolVersion, elicitation: bool, accept: bool) -> Pair {
    let state = State::default();
    let server = McpServer::new(Arc::new(api(state.clone())), Toolset::Task);
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        if let Ok(running) = server.serve(server_io).await {
            let _ = running.waiting().await;
        }
    });
    let asked = Arc::new(Mutex::new(Vec::new()));
    let handler = TestClient {
        version: version.clone(),
        elicitation,
        accept,
        asked: asked.clone(),
    };
    let client = if version == ProtocolVersion::V_2026_07_28 {
        handler
            .serve_with_lifecycle(
                client_io,
                ClientLifecycleMode::Discover {
                    preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                },
            )
            .await
            .unwrap()
    } else {
        handler.serve(client_io).await.unwrap()
    };
    Pair {
        client,
        state,
        asked,
    }
}

fn args(v: Value) -> rmcp::model::JsonObject {
    serde_json::from_value(v).unwrap()
}

fn text(result: &rmcp::model::CallToolResult) -> Value {
    serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap()
}

const VERSIONS: [ProtocolVersion; 2] =
    [ProtocolVersion::V_2025_11_25, ProtocolVersion::V_2026_07_28];

#[tokio::test]
async fn tools_list_carries_schemas_and_annotations() {
    for version in VERSIONS {
        let pair = connect(version, true, true).await;
        let tools = pair.client.list_all_tools().await.unwrap();
        let names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
        assert_eq!(names[0], "probes_list");
        assert!(names.contains(&"run_until".to_owned()));
        let run_until = tools.iter().find(|t| t.name == "run_until").unwrap();
        assert!(
            run_until
                .description
                .as_deref()
                .unwrap()
                .contains("Run until something happens")
        );
        assert!(run_until.output_schema.is_some());
        let props = run_until.input_schema.get("properties").unwrap();
        assert!(props.get("until").is_some() && props.get("timeout_ms").is_some());
        let inspect = tools.iter().find(|t| t.name == "inspect").unwrap();
        assert_eq!(
            inspect.annotations.as_ref().unwrap().read_only_hint,
            Some(true)
        );
        pair.client.cancel().await.unwrap();
    }
}

#[tokio::test]
async fn tool_answers_are_structured_and_next_names_tools() {
    for version in VERSIONS {
        let pair = connect(version, true, true).await;
        let result = pair
            .client
            .call_tool(CallToolRequestParams::new("probes_list"))
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(false));
        let structured = result.structured_content.clone().unwrap();
        assert_eq!(structured["probes"][0]["probe"], "probe:sim-1");
        assert_eq!(structured["summary"], "1 probe: sim-1, VTREF 3.30 V.");
        let next = structured["next"].as_array().unwrap();
        assert_eq!(
            next.len(),
            1,
            "suggestions for methods without a tool are dropped"
        );
        assert_eq!(next[0]["method"], "session_open");
        assert_eq!(
            text(&result),
            structured,
            "text content mirrors structured content"
        );
        assert_eq!(
            pair.state.lock().unwrap().callers.last().unwrap(),
            "test-agent"
        );
        pair.client.cancel().await.unwrap();
    }
}

#[tokio::test]
async fn errors_reach_the_agent_with_hints() {
    let pair = connect(ProtocolVersion::V_2025_11_25, true, true).await;
    let result = pair
        .client
        .call_tool(
            CallToolRequestParams::new("probes_list").with_arguments(args(json!({"bogus": true}))),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true));
    let error = &text(&result)["error"];
    assert_eq!(error["kind"], "invalid_params");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("unknown field `bogus`")
    );
    assert!(error["hint"].as_str().is_some());

    let unknown = pair
        .client
        .call_tool(CallToolRequestParams::new("no_such_tool"))
        .await;
    assert!(unknown.is_err(), "an unknown tool is a protocol error");
    pair.client.cancel().await.unwrap();
}

#[tokio::test]
async fn irreversible_writes_ask_the_person_on_every_protocol() {
    for version in VERSIONS {
        let pair = connect(version.clone(), true, true).await;
        let call = CallToolRequestParams::new("memory_write")
            .with_arguments(args(json!({"address": "0x1FFFC000", "hex": "00000000"})));
        let result = pair.client.call_tool(call).await.unwrap();
        assert_eq!(
            result.is_error,
            Some(false),
            "{version:?}: {:?}",
            result.content
        );
        assert_eq!(result.structured_content.unwrap()["verified"], true);
        let asked = pair.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 1, "{version:?}");
        assert!(asked[0].contains("never be debuggable"));
        {
            let seen = pair.state.lock().unwrap();
            assert_eq!(
                seen.grants,
                vec![("cfm:12".to_owned(), ClientKind::Person, true)]
            );
            assert_eq!(seen.writes, vec![GUARDED]);
        }
        pair.client.cancel().await.unwrap();
    }
}

#[tokio::test]
async fn a_declined_confirmation_stops_the_call() {
    for version in VERSIONS {
        let pair = connect(version, true, false).await;
        let call = CallToolRequestParams::new("memory_write")
            .with_arguments(args(json!({"address": GUARDED, "hex": "00000000"})));
        let result = pair.client.call_tool(call).await.unwrap();
        assert_eq!(result.is_error, Some(true));
        assert_eq!(text(&result)["error"]["kind"], "policy_denied");
        assert!(pair.state.lock().unwrap().writes.is_empty());
        pair.client.cancel().await.unwrap();
    }
}

#[tokio::test]
async fn without_elicitation_the_agent_is_told_how_a_person_confirms() {
    let pair = connect(ProtocolVersion::V_2025_11_25, false, true).await;
    let call = CallToolRequestParams::new("memory_write")
        .with_arguments(args(json!({"address": GUARDED, "hex": "00000000"})));
    let result = pair.client.call_tool(call).await.unwrap();
    assert_eq!(result.is_error, Some(true));
    let error = &text(&result)["error"];
    assert_eq!(error["kind"], "confirmation_required");
    assert!(
        error["hint"]
            .as_str()
            .unwrap()
            .contains("dseg confirm cfm:12")
    );
    assert!(pair.state.lock().unwrap().writes.is_empty());

    // A person confirms out of band; the agent retries with the handle.
    let call = CallToolRequestParams::new("memory_write").with_arguments(args(json!({
        "address": Addr(GUARDED), "hex": "00000000", "_meta": {"confirmation": "cfm:12"}
    })));
    let result = pair.client.call_tool(call).await.unwrap();
    assert_eq!(result.is_error, Some(false));
    pair.client.cancel().await.unwrap();
}

#[tokio::test]
async fn resources_and_prompts() {
    for version in VERSIONS {
        let pair = connect(version, true, true).await;
        let templates = pair.client.list_all_resource_templates().await.unwrap();
        assert!(templates.iter().any(|t| t.uri_template.contains("/mem/")));
        let read = pair
            .client
            .read_resource(ReadResourceRequestParams::new("dseg://ses/1/chip"))
            .await
            .unwrap();
        assert_eq!(read.contents.len(), 1);
        assert!(
            pair.client
                .read_resource(ReadResourceRequestParams::new("dseg://ses/9/chip"))
                .await
                .is_err()
        );

        let prompts = pair.client.list_all_prompts().await.unwrap();
        assert!(prompts.iter().any(|p| p.name == "triage_hard_fault"));
        let prompt = pair
            .client
            .get_prompt(GetPromptRequestParams::new("explain_recent_logs"))
            .await
            .unwrap();
        let text = serde_json::to_string(&prompt.messages).unwrap();
        assert!(text.contains("since:-30s"), "{text}");
        pair.client.cancel().await.unwrap();
    }
}

#[tokio::test]
async fn instructions_reach_the_client() {
    let pair = connect(ProtocolVersion::V_2025_11_25, true, true).await;
    let info = pair.client.peer_info().unwrap();
    assert!(info.instructions.as_deref().unwrap().contains("run_until"));
    pair.client.cancel().await.unwrap();
}

#[tokio::test]
async fn a_retry_cannot_grant_a_confirmation_this_server_never_asked_about() {
    // A client that skips the first call and sends a person's "answer" for some pending
    // confirmation straight away must not get it granted: this server only records answers
    // to the confirmations it asked about, for the call that needed each.
    let pair = connect(ProtocolVersion::V_2026_07_28, true, true).await;
    let mut answers = rmcp::model::InputResponses::new();
    answers.insert(
        "confirm".to_owned(),
        json!({"action": "accept", "content": {"confirm": true}}),
    );
    let forged = CallToolRequestParams::new("memory_write")
        .with_arguments(args(json!({"address": GUARDED, "hex": "00000000"})))
        .with_request_state("confirm:cfm:12")
        .with_input_responses(answers);
    let result = pair.client.call_tool(forged).await.unwrap();
    assert_eq!(result.is_error, Some(true), "{:?}", result.content);
    assert_eq!(text(&result)["error"]["kind"], "invalid_params");
    {
        let seen = pair.state.lock().unwrap();
        assert!(seen.grants.is_empty(), "nothing may be granted");
        assert!(seen.writes.is_empty(), "nothing may be written");
    }
    pair.client.cancel().await.unwrap();
}

#[tokio::test]
async fn hints_name_tools_rather_than_api_methods() {
    let pair = connect(ProtocolVersion::V_2025_11_25, true, true).await;
    let result = pair
        .client
        .call_tool(
            CallToolRequestParams::new("probes_list").with_arguments(args(json!({"bogus": true}))),
        )
        .await
        .unwrap();
    let error = &text(&result)["error"];
    let hint = error["hint"].as_str().unwrap();
    assert!(!hint.contains("api.describe"), "{hint}");
    assert!(hint.contains("input schema"), "{hint}");
    assert!(
        error["message"].as_str().unwrap().contains("probes_list"),
        "{error}"
    );
    pair.client.cancel().await.unwrap();
}
