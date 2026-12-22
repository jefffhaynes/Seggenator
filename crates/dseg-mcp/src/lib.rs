//! The MCP server: the debug API as tools, resources and prompts for AI agents.
//!
//! Every tool is one API method, so the MCP server holds no debugging logic of its own: it
//! translates. A tool's input and output schemas are the method's parameter and result
//! schemas; its answer is the method's answer as `structuredContent` (and as JSON text for
//! clients that read only text); its annotations follow the method's safety tier.
//!
//! What MCP adds on top of the API:
//!
//! - `next` suggestions name tools instead of API methods.
//! - Calls that need a person's confirmation ask the person through elicitation: as an
//!   `input_required` result on protocol 2026-07-28, or as an `elicitation/create` request
//!   on older protocols. The person's answer, never the model's, grants it.
//! - `dseg://` URIs from answers can be read as resources, and the open sessions are listed
//!   as resources.
//! - Prompts start common workflows: hard fault triage, board bring-up, stack overflow
//!   hunting, explaining recent logs.
//!
//! The server speaks every protocol version rmcp knows, from 2024-11-05 to 2026-07-28.

#![warn(missing_docs)]

mod prompts;
mod tools;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use dseg_api::methods::confirm::ConfirmationRequest;
use dseg_api::methods::resource::ResourceSlice;
use dseg_api::methods::session::Sessions;
use dseg_api::{Api, ApiError, Call, ClientInfo, ClientKind, ErrorKind, Reply};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ElicitRequest,
    ElicitRequestParams, ElicitationAction, GetPromptRequestParams, GetPromptResponse,
    GetPromptResult, Implementation, InputRequest, InputRequests, InputRequiredResult,
    ListPromptsResult, ListResourceTemplatesResult, ListResourcesResult, ListToolsResult,
    PaginatedRequestParams, Prompt, PromptArgument, PromptMessage, ProtocolVersion,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, ResourceTemplate, Role, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler, ServiceExt};
use serde_json::{Value, json};

pub use tools::{TASK_TOOLS, ToolDef, Toolset};

/// The text MCP clients get as the server's `instructions`.
pub const INSTRUCTIONS: &str = include_str!("instructions.md");

/// Prefix of the `requestState` of a pending confirmation in the MRTR flow.
const CONFIRM_STATE: &str = "confirm:";
/// Key of the confirmation elicitation in `inputRequests`.
const CONFIRM_KEY: &str = "confirm";

/// The MCP server.
#[derive(Clone)]
pub struct McpServer {
    inner: Arc<Inner>,
}

struct Inner {
    api: Arc<dyn Api>,
    person_api: Arc<dyn Api>,
    tools: Vec<tools::ResolvedTool>,
    client: Mutex<Arc<ClientInfo>>,
    identified: tokio::sync::OnceCell<()>,
    /// Confirmations this server asked the person about, by handle, with the API method
    /// and arguments of the tool call that needed each. A retry that carries a person's
    /// answer must name one of these for the same call; anything else in its
    /// `requestState` could otherwise grant some other client's pending confirmation.
    asked: Mutex<BTreeMap<String, (String, Value)>>,
}

/// Tool arguments as compared between a call and its retry: without `_meta`.
fn comparable(args: &Value) -> Value {
    match args {
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(k, _)| k.as_str() != "_meta")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        other => other.clone(),
    }
}

impl std::fmt::Debug for McpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServer")
            .field("tools", &self.inner.tools.len())
            .finish_non_exhaustive()
    }
}

impl McpServer {
    /// A server that calls `api`, offering `toolset`.
    ///
    /// Confirmations a person grants through elicitation go to `api` too, with the
    /// person's identity. When `api` is a connection whose identity is fixed (a socket to
    /// the daemon), use [`McpServer::with_person_api`] to name a second connection that
    /// identified itself as a person.
    pub fn new(api: Arc<dyn Api>, toolset: Toolset) -> Self {
        let id = dseg_api::rpc::next_client_id();
        McpServer {
            inner: Arc::new(Inner {
                person_api: api.clone(),
                api,
                tools: tools::build(toolset),
                client: Mutex::new(Arc::new(ClientInfo::new(
                    id,
                    "mcp-client",
                    ClientKind::Agent,
                ))),
                identified: tokio::sync::OnceCell::new(),
                asked: Mutex::new(BTreeMap::new()),
            }),
        }
    }

    /// Routes confirmations granted by a person through `person_api`.
    ///
    /// # Panics
    ///
    /// If called after the server was cloned, for example after it started serving.
    pub fn with_person_api(mut self, person_api: Arc<dyn Api>) -> Self {
        Arc::get_mut(&mut self.inner)
            .expect("configure the MCP server before serving it")
            .person_api = person_api;
        self
    }

    /// Serves MCP on stdin and stdout until the client disconnects.
    pub async fn serve_stdio(self) -> std::io::Result<()> {
        let running = self
            .serve(rmcp::transport::stdio())
            .await
            .map_err(std::io::Error::other)?;
        running.waiting().await.map_err(std::io::Error::other)?;
        Ok(())
    }

    /// The tools offered, in list order.
    pub fn tool_names(&self) -> Vec<String> {
        self.inner.tools.iter().map(|t| t.name.clone()).collect()
    }

    /// The calling client, named after the MCP client once it says who it is.
    async fn client(&self, context: &RequestContext<RoleServer>) -> Arc<ClientInfo> {
        if let Some(info) = context.client_info() {
            let changed = {
                let mut current = self.inner.client.lock().unwrap_or_else(|p| p.into_inner());
                if current.name != info.name {
                    let mut updated = (**current).clone();
                    updated.name = info.name.clone();
                    updated.version = Some(info.version.clone());
                    *current = Arc::new(updated);
                    true
                } else {
                    false
                }
            };
            if changed || !self.inner.identified.initialized() {
                let name = info.name.clone();
                let api = self.inner.api.clone();
                let client = self.current_client();
                self.inner
                    .identified
                    .get_or_init(|| async move {
                        // Tell a daemon who this connection is; in process this is a no-op.
                        let params = json!({"name": name, "kind": "agent"});
                        if let Ok(call) = Call::json(client, "client.hello", params) {
                            let _ = api.call(call).await;
                        }
                    })
                    .await;
            }
        }
        self.current_client()
    }

    fn current_client(&self) -> Arc<ClientInfo> {
        self.inner
            .client
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// A client with the person's identity, for granting confirmations they answered.
    fn person(&self) -> Arc<ClientInfo> {
        let agent = self.current_client();
        Arc::new(ClientInfo {
            id: agent.id,
            name: format!("{} (via elicitation)", agent.name),
            kind: ClientKind::Person,
            version: agent.version.clone(),
        })
    }

    fn tool(&self, name: &str) -> Option<&tools::ResolvedTool> {
        self.inner.tools.iter().find(|t| t.name == name)
    }

    /// The tool name for an API method, when the method is offered as a tool.
    fn tool_for_method(&self, method: &str) -> Option<&str> {
        self.inner
            .tools
            .iter()
            .find(|t| t.method.name == method)
            .map(|t| t.name.as_str())
    }

    /// `text` with every API method name that is offered as a tool replaced by the tool's
    /// name, so that hints such as "Halt it with core.halt" name what the agent can call.
    fn tool_names_in(&self, text: &str) -> String {
        let mut methods: Vec<(&str, &str)> = self
            .inner
            .tools
            .iter()
            .filter(|t| t.method.name != t.name)
            .map(|t| (t.method.name, t.name.as_str()))
            .collect();
        // Longest first, so that no name is replaced inside a longer one.
        methods.sort_by_key(|(m, _)| std::cmp::Reverse(m.len()));
        let part_of_name = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.';
        let mut out = text.to_owned();
        for (method, tool) in methods {
            let mut result = String::with_capacity(out.len());
            let mut rest = out.as_str();
            while let Some(at) = rest.find(method) {
                let before = rest[..at].chars().next_back();
                let after = rest[at + method.len()..].chars().next();
                let whole = !before.is_some_and(part_of_name)
                    && !after.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                result.push_str(&rest[..at]);
                result.push_str(if whole { tool } else { method });
                rest = &rest[at + method.len()..];
            }
            result.push_str(rest);
            out = result;
        }
        out
    }

    /// Rewrites the string member `key` of `value` with [`Self::tool_names_in`].
    fn rename_in(&self, value: &mut Value, key: &str) {
        if let Some(Value::String(text)) = value.get_mut(key) {
            *text = self.tool_names_in(text);
        }
    }

    /// Rewrites `next` suggestions to name tools; drops ones for methods not offered.
    fn retarget(&self, value: &mut Value) {
        let Some(Value::Array(next)) = value.get_mut("next") else {
            return;
        };
        next.retain_mut(|n| {
            let Some(method) = n.get("method").and_then(Value::as_str) else {
                return false;
            };
            match self.tool_for_method(method) {
                Some(tool) => {
                    n["method"] = Value::String(tool.to_owned());
                    true
                }
                None => false,
            }
        });
        if next.is_empty()
            && let Value::Object(o) = value
        {
            o.remove("next");
        }
    }

    fn success(&self, mut value: Value) -> CallToolResult {
        self.retarget(&mut value);
        self.rename_in(&mut value, "summary");
        CallToolResult::structured(value)
    }

    fn failure(&self, error: &ApiError) -> CallToolResult {
        let mut error =
            serde_json::to_value(error).unwrap_or_else(|_| json!({"message": error.message}));
        self.retarget(&mut error);
        if error.get("kind").and_then(Value::as_str) == Some("invalid_params")
            && let Some(Value::String(hint)) = error.get_mut("hint")
            && hint.contains("api.describe")
        {
            // The API's hint points at api.describe, which is not a tool; the tool's own
            // input schema is what an agent can check its arguments against.
            *hint = "Check the arguments against this tool's input schema.".to_owned();
        }
        self.rename_in(&mut error, "message");
        self.rename_in(&mut error, "hint");
        CallToolResult::error(vec![ContentBlock::text(
            json!({"error": error}).to_string(),
        )])
    }

    async fn call(
        &self,
        client: Arc<ClientInfo>,
        method: &str,
        args: Value,
    ) -> Result<Value, ApiError> {
        let call = Call::json(client, method, args)?;
        self.inner.api.call(call).await
    }

    /// Grants or refuses a confirmation as the person who answered the elicitation.
    async fn decide(&self, confirmation: &str, granted: bool) -> Result<(), ApiError> {
        let params = json!({"confirmation": confirmation, "refuse": !granted});
        let call = Call::json(self.person(), "confirm.grant", params)?;
        self.inner.person_api.call(call).await.map(|_| ())
    }

    /// Asks the person to confirm the call that `error` refused, by whatever route the
    /// client supports.
    async fn ask_person(
        &self,
        error: ApiError,
        method: &str,
        args: Value,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let Some(request) = error
            .details
            .clone()
            .and_then(|d| serde_json::from_value::<ConfirmationRequest>(d).ok())
        else {
            return Ok(self.failure(&error).into());
        };
        let elicitation_ok = context
            .client_capabilities()
            .is_some_and(|caps| caps.elicitation.is_some());
        if !elicitation_ok {
            let error = error.hint(format!(
                "A person must confirm this. This client cannot ask them, so ask the person to run `dseg confirm {}` in a terminal, then repeat this call with the same arguments plus \"_meta\": {{\"confirmation\": \"{}\"}}.",
                request.confirmation, request.confirmation
            ));
            return Ok(self.failure(&error).into());
        }
        self.inner
            .asked
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(
                request.confirmation.to_string(),
                (method.to_owned(), comparable(&args)),
            );
        let params = confirm_elicitation(&request);
        let stateless = context
            .protocol_version()
            .is_some_and(|v| v.as_str() >= ProtocolVersion::V_2026_07_28.as_str());
        if stateless {
            let mut requests = InputRequests::new();
            requests.insert(
                CONFIRM_KEY.to_owned(),
                InputRequest::Elicitation(ElicitRequest::new(params)),
            );
            let state = format!("{CONFIRM_STATE}{}", request.confirmation);
            return Ok(InputRequiredResult::new(Some(requests), Some(state)).into());
        }
        let answer = match context.peer.create_elicitation(params).await {
            Ok(answer) => answer,
            Err(e) => {
                let error = error.hint(format!(
                    "Asking the person failed ({e}). Ask them to run `dseg confirm {}`.",
                    request.confirmation
                ));
                return Ok(self.failure(&error).into());
            }
        };
        let granted = answer.action == ElicitationAction::Accept
            && answer
                .content
                .as_ref()
                .and_then(|c| c.get("confirm"))
                .and_then(Value::as_bool)
                == Some(true);
        self.finish_confirmation(&request.confirmation.to_string(), granted, method, args)
            .await
    }

    /// Records the person's answer and, if they agreed, runs the call again with the grant.
    async fn finish_confirmation(
        &self,
        confirmation: &str,
        granted: bool,
        method: &str,
        mut args: Value,
    ) -> Result<CallToolResponse, McpError> {
        let asked = self
            .inner
            .asked
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(confirmation);
        if asked.is_none_or(|(m, a)| m != method || a != comparable(&args)) {
            let e = ApiError::invalid_params(format!(
                "{confirmation} is not a confirmation this server asked the person about for this call"
            ))
            .hint("Make the call again without a request state; if it needs a person's confirmation, they will be asked.");
            return Ok(self.failure(&e).into());
        }
        if let Err(e) = self.decide(confirmation, granted).await {
            return Ok(self.failure(&e).into());
        }
        if !granted {
            let e = ApiError::new(
                ErrorKind::PolicyDenied,
                "The person declined to confirm this call, so it did not run.",
            )
            .hint("Do not retry it. Ask the person what they would like to do instead.");
            return Ok(self.failure(&e).into());
        }
        if let Value::Object(o) = &mut args {
            o.insert("_meta".into(), json!({"confirmation": confirmation}));
        }
        let client = self.current_client();
        Ok(match self.call(client, method, args).await {
            Ok(v) => self.success(v),
            Err(e) => self.failure(&e),
        }
        .into())
    }
}

fn confirm_elicitation(request: &ConfirmationRequest) -> ElicitRequestParams {
    let schema = json!({
        "type": "object",
        "properties": {
            "confirm": {
                "type": "boolean",
                "title": "I understand this cannot be undone",
                "description": "Tick to let the debugger do this.",
                "default": false
            }
        },
        "required": ["confirm"]
    });
    ElicitRequestParams::FormElicitationParams {
        meta: None,
        message: request.prompt.clone(),
        requested_schema: serde_json::from_value(schema).expect("the confirmation schema is valid"),
    }
}

impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_prompts()
                .enable_resources()
                .enable_tools()
                .build(),
        )
        .with_server_info(Implementation::new("dseg", env!("CARGO_PKG_VERSION")))
        .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(
            self.inner.tools.iter().map(|t| t.tool.clone()).collect(),
        ))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let Some(tool) = self.tool(&request.name) else {
            return Err(McpError::invalid_params(
                format!("There is no tool named {:?}.", request.name),
                None,
            ));
        };
        let method = tool.method.name;
        let args = Value::Object(request.arguments.clone().unwrap_or_default());

        // A retry after the person answered a confirmation (protocol 2026-07-28).
        if let Some(confirmation) = request
            .request_state
            .as_deref()
            .and_then(|s| s.strip_prefix(CONFIRM_STATE))
        {
            let answer = request
                .input_responses
                .as_ref()
                .and_then(|r| r.get(CONFIRM_KEY));
            let granted = answer.is_some_and(|a| {
                a.get("action").and_then(Value::as_str) == Some("accept")
                    && a.pointer("/content/confirm").and_then(Value::as_bool) == Some(true)
            });
            return self
                .finish_confirmation(confirmation, granted, method, args)
                .await;
        }

        let client = self.client(&context).await;
        match self.call(client, method, args.clone()).await {
            Ok(value) => Ok(self.success(value).into()),
            Err(e) if e.kind == ErrorKind::ConfirmationRequired => {
                self.ask_person(e, method, args, context).await
            }
            Err(e) => Ok(self.failure(&e).into()),
        }
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let client = self.client(&context).await;
        let sessions = match self.call(client, "session.list", json!({})).await {
            Ok(v) => serde_json::from_value::<Reply<Sessions>>(v)
                .map(|r| r.data.sessions)
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let mut resources = Vec::new();
        for s in sessions {
            let n = s.session.0;
            let chip = &s.chip.name;
            resources.push(
                Resource::new(format!("dseg://ses/{n}/status"), format!("ses-{n}-status"))
                    .with_title(format!("Session {} status ({chip})", s.session))
                    .with_description("Run state, PC, image, breakpoints, RTT and clients.")
                    .with_mime_type("application/json"),
            );
            resources.push(
                Resource::new(format!("dseg://ses/{n}/chip"), format!("ses-{n}-chip"))
                    .with_title(format!("{chip} memory map"))
                    .with_description("Cores, memory map and debug features.")
                    .with_mime_type("application/json"),
            );
            resources.push(
                Resource::new(format!("dseg://ses/{n}/rtt"), format!("ses-{n}-rtt"))
                    .with_title(format!("Session {} RTT log", s.session))
                    .with_description("The most recent decoded RTT lines.")
                    .with_mime_type("application/json"),
            );
            resources.push(
                Resource::new(format!("dseg://ses/{n}/record"), format!("ses-{n}-record"))
                    .with_title(format!("Session {} journal", s.session))
                    .with_description("Calls made and target events, newest last.")
                    .with_mime_type("application/json"),
            );
        }
        Ok(ListResourcesResult::with_all_items(resources))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        Ok(ListResourceTemplatesResult::with_all_items(
            dseg_api::uri::TEMPLATES
                .iter()
                .map(|t| {
                    ResourceTemplate::new(t.uri_template, t.name)
                        .with_description(t.description)
                        .with_mime_type(t.mime_type)
                })
                .collect(),
        ))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let client = self.client(&context).await;
        let value = self
            .call(client, "resource.read", json!({"uri": request.uri}))
            .await
            .map_err(|e| {
                let data = serde_json::to_value(&e).ok();
                match e.kind {
                    ErrorKind::InvalidParams | ErrorKind::NotFound => {
                        McpError::resource_not_found(e.to_string(), data)
                    }
                    _ => McpError::internal_error(e.to_string(), data),
                }
            })?;
        let slice: Reply<ResourceSlice> = serde_json::from_value(value)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let mut contents = ResourceContents::text(slice.data.text, slice.data.uri)
            .with_mime_type(slice.data.mime_type);
        if let Some(more) = slice.data.more {
            let mut meta = rmcp::model::MetaObject::new();
            meta.insert("dseg/more".into(), Value::String(more.uri));
            contents = contents.with_meta(meta);
        }
        Ok(ReadResourceResult::new(vec![contents]).into())
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        Ok(ListPromptsResult::with_all_items(
            prompts::PROMPTS
                .iter()
                .map(|p| {
                    let args: Vec<PromptArgument> = p
                        .arguments
                        .iter()
                        .map(|(name, description, required)| {
                            PromptArgument::new(*name)
                                .with_description(*description)
                                .with_required(*required)
                        })
                        .collect();
                    Prompt::new(
                        p.name,
                        Some(p.description),
                        (!args.is_empty()).then_some(args),
                    )
                    .with_title(p.title)
                })
                .collect(),
        ))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        let Some(prompt) = prompts::PROMPTS.iter().find(|p| p.name == request.name) else {
            return Err(McpError::invalid_params(
                format!("There is no prompt named {:?}.", request.name),
                None,
            ));
        };
        let args: BTreeMap<String, String> = request
            .arguments
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(k, v)| match v {
                Value::String(s) => Some((k, s)),
                Value::Null => None,
                other => Some((k, other.to_string())),
            })
            .collect();
        let text = prompts::render(prompt, &args).map_err(|e| McpError::invalid_params(e, None))?;
        Ok(
            GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                .with_description(prompt.description)
                .into(),
        )
    }
}
