mod updates;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use bh_provider::{ProviderRequest, ReasoningConfig, ReasoningDisplay};
use bh_types::{
    ContentBlock, McpServerSpec, Message, Role, StopReason, TextBlock,
    ipc::{Attachment, CloseReason, ErrorEnvelope, StreamFrame, ToolDecision, UiEvent},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader},
    sync::{mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;

use crate::{
    agent::{self, Agent, PermissionMode},
    commands::{self, AppState, Host},
    providers,
    sessions::ProjectContext,
    turn::FrameSink,
};

const PROTOCOL_VERSION: u64 = 1;
const RESOLVE_TIMEOUT: Duration = Duration::from_mins(1);
const CLOSE_WAIT: Duration = Duration::from_secs(5);
const MODES: [(&str, &str, &str); 5] = [
    (
        "ask",
        "Ask first",
        "Ask before changing files or running commands.",
    ),
    (
        "custom",
        "Your rules",
        "Follow the permission rules saved in Barry.",
    ),
    (
        "allow",
        "Do not ask",
        "Work without asking. Risky actions still ask.",
    ),
    (
        "plan",
        "Plan only",
        "Read and plan without changing anything.",
    ),
    ("deny", "Chat only", "Answer without using any tool."),
];

struct Failure {
    code: i64,
    message: String,
}

impl Failure {
    fn params(message: impl Into<String>) -> Self {
        Self {
            code: -32602,
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            code: -32603,
            message: message.into(),
        }
    }
}

impl From<ErrorEnvelope> for Failure {
    fn from(error: ErrorEnvelope) -> Self {
        Self::internal(error.message)
    }
}

struct Session {
    root: PathBuf,
    servers: Vec<McpServerSpec>,
    extensions: Arc<bh_ext::Extensions>,
    state: Mutex<Progress>,
}

struct Progress {
    mode: String,
    messages: Vec<Message>,
    active: Option<CancellationToken>,
    turns: u64,
    ledger: Option<crate::run_context::Ledger>,
}

impl Session {
    fn state(&self) -> MutexGuard<'_, Progress> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Server {
    app: AppState,
    todos: crate::todos::Todos,
    provider: Option<String>,
    model: Option<String>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    waiting: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    next: AtomicU64,
    out: mpsc::UnboundedSender<Value>,
}

struct Sink {
    server: Arc<Server>,
    session: Arc<Session>,
    id: String,
    view: Mutex<updates::View>,
}

impl FrameSink for Sink {
    fn send(&self, frame: StreamFrame) -> Result<(), String> {
        match frame {
            StreamFrame::Batch { events } => {
                let mut view = self.view.lock().unwrap_or_else(PoisonError::into_inner);
                for event in events {
                    let planned =
                        matches!(&event, UiEvent::ToolResult { name, .. } if name == "todo_write");
                    if let Some(update) = view.translate(event) {
                        self.server.update(&self.id, &update);
                    }
                    if planned {
                        let items = self.server.todos.list(&self.id);
                        self.server.update(&self.id, &updates::plan(&items));
                    }
                }
            }
            StreamFrame::Approval {
                call_id,
                name,
                preview,
                ..
            } => {
                let call = self
                    .view
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .pending(&call_id, &name, &preview);
                let server = Arc::clone(&self.server);
                let session = Arc::clone(&self.session);
                let id = self.id.clone();
                tokio::spawn(async move {
                    let decision = server.permission(&id, &name, call).await;
                    let approved = decision != ToolDecision::Deny;
                    let _ = server.app.approvals().decide(&id, &call_id, decision);
                    if approved && name == "plan_ready" {
                        "ask".clone_into(&mut session.state().mode);
                        server.update(
                            &id,
                            &json!({"sessionUpdate": "current_mode_update", "currentModeId": "ask"}),
                        );
                    }
                });
            }
            StreamFrame::Question { call_id, .. } => {
                let server = Arc::clone(&self.server);
                let id = self.id.clone();
                tokio::spawn(async move {
                    let _ = server.app.approvals().answer_question(&id, &call_id, None);
                });
            }
            StreamFrame::MessageRead { .. }
            | StreamFrame::Closed { .. }
            | StreamFrame::Usage(_) => {}
        }
        Ok(())
    }
}

struct Active {
    server: Arc<Server>,
    session: Arc<Session>,
    id: String,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.session.state().active = None;
        self.server.app.approvals().forget_run(&self.id, &self.id);
    }
}

fn offered(name: &str) -> bool {
    !matches!(
        name,
        "question"
            | "send_message"
            | "enter_plan_mode"
            | "generate_video"
            | "code_mode"
            | "list_agent_models"
            | "workflow_run"
            | "delegate"
            | "delegate_continue"
            | "record_learning"
            | "new_context"
            | "get_additional_context"
            | "read_notifications"
            | "websocket_monitor"
            | "suggest_extensions"
            | "send_user_file"
            | "artifact_publish"
            | "share_onboarding_guide"
            | "notify_user"
            | "submit_and_exit"
            | "report_findings"
            | "connector_list"
            | "model_search"
            | "plugin_remove"
            | "skill_inspect"
            | "skill_save"
            | "skill_remove"
            | "play_media"
    ) && ![
        "task_",
        "automation_",
        "mcp_server_",
        "settings_",
        "session_",
        "conversation_",
        "agent_",
        "checkpoint_",
        "worktree_",
        "instructions_",
        "command_",
        "profile_",
        "provider_",
        "change_history",
        "change_undo",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

pub async fn serve<R, W>(
    app: AppState,
    provider: Option<String>,
    model: Option<String>,
    input: R,
    mut output: W,
) -> Result<(), String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        while let Some(message) = outgoing.recv().await {
            let line = format!("{message}\n");
            if output.write_all(line.as_bytes()).await.is_err() || output.flush().await.is_err() {
                break;
            }
        }
    });
    let server = Arc::new(Server {
        app,
        todos: crate::todos::Todos::default(),
        provider,
        model,
        sessions: Mutex::default(),
        waiting: Mutex::default(),
        next: AtomicU64::new(1),
        out,
    });
    let mut lines = BufReader::new(input).lines();
    let result = loop {
        match lines.next_line().await {
            Ok(Some(line)) if line.trim().is_empty() => {}
            Ok(Some(line)) => match serde_json::from_str(&line) {
                Ok(message) => Arc::clone(&server).receive(&message),
                Err(_) => server.fail(&Value::Null, -32700, "Parse error"),
            },
            Ok(None) => break Ok(()),
            Err(error) => break Err(error.to_string()),
        }
    };
    server.close().await;
    drop(server);
    let _ = tokio::time::timeout(CLOSE_WAIT, writer).await;
    result
}

impl Server {
    fn sessions(&self) -> MutexGuard<'_, HashMap<String, Arc<Session>>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn waiting(&self) -> MutexGuard<'_, HashMap<u64, oneshot::Sender<Value>>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn session(&self, params: &Value) -> Result<(String, Arc<Session>), Failure> {
        let id = params["sessionId"].as_str().unwrap_or_default();
        self.sessions()
            .get(id)
            .map(|session| (id.to_owned(), Arc::clone(session)))
            .ok_or_else(|| Failure::params("Unknown session."))
    }

    fn post(&self, message: Value) {
        let _ = self.out.send(message);
    }

    fn fail(&self, id: &Value, code: i64, message: &str) {
        self.post(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}));
    }

    fn update(&self, session: &str, update: &Value) {
        self.post(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {"sessionId": session, "update": update}
        }));
    }

    fn receive(self: Arc<Self>, message: &Value) {
        let id = message.get("id").cloned();
        let Some(method) = message["method"].as_str().map(str::to_owned) else {
            let answer = id
                .and_then(|id| id.as_u64())
                .and_then(|id| self.waiting().remove(&id));
            if let Some(answer) = answer {
                let _ = answer.send(message["result"].clone());
            }
            return;
        };
        let params = message["params"].clone();
        let Some(id) = id else {
            if method == "session/cancel"
                && let Ok((_, session)) = self.session(&params)
                && let Some(cancel) = &session.state().active
            {
                cancel.cancel();
            }
            return;
        };
        if method == "session/prompt" {
            let started = self
                .session(&params)
                .and_then(|(name, session)| self.begin(name, session));
            match started {
                Err(error) => self.fail(&id, error.code, &error.message),
                Ok((active, cancel, turn)) => {
                    tokio::spawn(async move {
                        let outcome = self.prompt(&active, &cancel, turn, &params["prompt"]).await;
                        drop(active);
                        self.answer(&id, outcome);
                    });
                }
            }
            return;
        }
        let outcome = match method.as_str() {
            "initialize" => Ok(initialize()),
            "authenticate" => Ok(json!({})),
            "session/new" => self.create(&params),
            "session/set_mode" => self.set_mode(&params),
            _ => Err(Failure {
                code: -32601,
                message: format!("Method not found: {method}"),
            }),
        };
        self.answer(&id, outcome);
    }

    fn answer(&self, id: &Value, outcome: Result<Value, Failure>) {
        match outcome {
            Ok(result) => self.post(json!({"jsonrpc": "2.0", "id": id, "result": result})),
            Err(error) => self.fail(id, error.code, &error.message),
        }
    }

    fn create(&self, params: &Value) -> Result<Value, Failure> {
        let root = PathBuf::from(params["cwd"].as_str().unwrap_or_default());
        if !root.is_absolute() || !root.is_dir() {
            return Err(Failure::params("cwd must be the full path of a folder."));
        }
        let servers = servers(&params["mcpServers"])?;
        let settings = self.app.readable_settings()?;
        let mode = if settings.plan_mode {
            "plan"
        } else {
            MODES
                .iter()
                .map(|mode| mode.0)
                .find(|mode| *mode == settings.permission_mode)
                .unwrap_or("ask")
        };
        let id = format!("acp-{:032x}", rand::random::<u128>());
        self.sessions().insert(
            id.clone(),
            Arc::new(Session {
                root,
                servers,
                extensions: Arc::new(bh_ext::Extensions::from_environment()),
                state: Mutex::new(Progress {
                    mode: mode.to_owned(),
                    messages: Vec::new(),
                    active: None,
                    turns: 0,
                    ledger: None,
                }),
            }),
        );
        let modes: Vec<Value> = MODES
            .iter()
            .map(|(id, name, description)| {
                json!({"id": id, "name": name, "description": description})
            })
            .collect();
        Ok(json!({
            "sessionId": id,
            "modes": {"currentModeId": mode, "availableModes": modes}
        }))
    }

    fn set_mode(&self, params: &Value) -> Result<Value, Failure> {
        let (_, session) = self.session(params)?;
        let mode = params["modeId"].as_str().unwrap_or_default();
        if !MODES.iter().any(|known| known.0 == mode) {
            return Err(Failure::params("Unknown mode."));
        }
        mode.clone_into(&mut session.state().mode);
        Ok(json!({}))
    }

    async fn permission(&self, session: &str, name: &str, call: Value) -> ToolDecision {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.waiting().insert(id, sender);
        let mut options = vec![json!({"optionId": "allow", "name": "Allow", "kind": "allow_once"})];
        if name != "plan_ready" {
            options.push(json!({
                "optionId": "always",
                "name": "Allow for this conversation",
                "kind": "allow_always"
            }));
        }
        options.push(json!({"optionId": "reject", "name": "Reject", "kind": "reject_once"}));
        self.post(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/request_permission",
            "params": {"sessionId": session, "toolCall": call, "options": options}
        }));
        let answer = receiver.await.unwrap_or_default();
        match answer["outcome"]["optionId"].as_str() {
            Some("allow") => ToolDecision::Allow,
            Some("always") => ToolDecision::AllowSession,
            _ => ToolDecision::Deny,
        }
    }

    fn begin(
        self: &Arc<Self>,
        id: String,
        session: Arc<Session>,
    ) -> Result<(Active, CancellationToken, u64), Failure> {
        let cancel = CancellationToken::new();
        let turn = {
            let mut state = session.state();
            if state.active.is_some() {
                return Err(Failure::params("The session is still answering."));
            }
            state.active = Some(cancel.clone());
            state.turns += 1;
            state.turns
        };
        Ok((
            Active {
                server: Arc::clone(self),
                session,
                id,
            },
            cancel,
            turn,
        ))
    }

    #[allow(clippy::too_many_lines)]
    async fn prompt(
        self: &Arc<Self>,
        active: &Active,
        cancel: &CancellationToken,
        turn: u64,
        prompt: &Value,
    ) -> Result<Value, Failure> {
        let Active { session, id, .. } = active;
        let (text, attachments) = content(prompt)?;
        let (mode, mut messages) = {
            let state = session.state();
            (state.mode.clone(), state.messages.clone())
        };
        let mut settings =
            crate::sessions::settings_in_folder(self.app.readable_settings()?, &session.root);
        if let Some(provider) = &self.provider {
            settings.provider.clone_from(provider);
        }
        if let Some(model) = &self.model {
            settings.model.clone_from(model);
        }
        if settings.model.trim().is_empty() {
            return Err(Failure::internal(
                "Choose a model in Barry's settings first.",
            ));
        }
        settings.plan_mode = mode == "plan";
        settings.trio.enabled = false;
        settings.mcp_servers.extend(session.servers.iter().cloned());
        bh_tools::configure_web_search(
            &settings.web_search.provider,
            &settings.web_search.endpoint,
            settings.web_search.max_results,
        );
        #[cfg(not(test))]
        crate::apply_tool_settings(&settings);
        let resolved = tokio::select! {
            () = cancel.cancelled() => return Ok(json!({"stopReason": "cancelled"})),
            resolved = tokio::time::timeout(
                RESOLVE_TIMEOUT,
                providers::resolve(&self.app, &settings, id),
            ) => resolved
                .map_err(|_| Failure::internal("The provider took too long to prepare."))??,
        };
        let ledger = self.ledger(
            session,
            id,
            settings.budget,
            resolved.price(self.app.catalog(), &settings),
        );
        crate::images::register(id, resolved.images);
        let provider = resolved.provider;
        let catalog = self.app.catalog();
        let mut capabilities = provider.capabilities(&settings.model);
        if let Some(vision) = catalog.vision(&settings.provider, &settings.model) {
            capabilities.vision_input = vision;
        }
        let permission = PermissionMode::parse(&mode);
        let context = project(&session.root);
        let (tools, text_tools, mut system) = commands::turn_tools(
            &Host {
                state: &self.app,
                extensions: Arc::clone(&session.extensions),
                offers: offered,
            },
            &settings,
            &context,
            Some(&session.root),
            permission,
            capabilities.tools,
            &text,
        )
        .await;
        system
            .segments
            .retain(|segment| segment.text != commands::TASK_GUIDANCE);
        let single_turn = commands::single_turn(&settings) && permission != PermissionMode::Deny;
        let mut blocks = vec![ContentBlock::Text(TextBlock { text })];
        blocks.extend(crate::attachments::resolve(
            attachments,
            capabilities.vision_input,
            Some(&session.root),
        )?);
        let user = Message {
            role: Role::User,
            origin: None,
            blocks,
        };
        messages.push(user.clone());
        let efforts =
            catalog.supported_efforts(&settings.provider, &settings.model, &capabilities.efforts);
        let mut run_context = crate::run_context::RunContext::root(id.clone());
        run_context.set_model(&settings.provider, &settings.model);
        run_context.enforce_catalog = true;
        run_context.ledger = ledger;
        run_context.single_turn = single_turn;
        run_context.servers.clone_from(&settings.mcp_servers);
        run_context.compact_tokens = settings.compact_tokens;
        run_context.compaction = settings.compaction;
        run_context.set_context_limit(catalog.context_limit(&settings.provider, &settings.model));
        let request = ProviderRequest {
            max_output_tokens: catalog
                .output_limit(&settings.provider, &settings.model)
                .unwrap_or(capabilities.max_output_tokens),
            reasoning: ReasoningConfig {
                effort: commands::parse_effort(&settings.effort).clamp_to(&efforts),
                display: ReasoningDisplay::Summarized,
            },
            cache: agent::provider_cache(
                &settings.cache,
                provider.kind(),
                capabilities.cache.mode,
                id,
                &settings.model,
            ),
            model: settings.model,
            system,
            messages,
            tools,
        };
        let sink = Sink {
            server: Arc::clone(self),
            session: Arc::clone(session),
            id: id.clone(),
            view: Mutex::new(updates::View::new(session.root.clone(), turn)),
        };
        let agent = Agent {
            session: id,
            project: Some(&session.root),
            permission,
            shell: bh_tools::Shell::parse(&settings.shell),
            review: None,
            approvals: self.app.approvals(),
            cancel: cancel.clone(),
            correlation: id,
            store: None,
            tasks: None,
            todos: Some(&self.todos),
            extensions: Some(&session.extensions),
            text_tools,
            run: Some(&run_context),
        };
        let renew: agent::Renew = Box::new(|| Box::pin(async { None }));
        let run = agent::run(provider.as_ref(), request, &agent, &sink, &renew).await;
        if let Some(ledger) = &run_context.ledger {
            ledger.save();
        }
        {
            let mut state = session.state();
            state.messages.push(user);
            state.messages.extend(run.messages);
        }
        let reason = match run.close {
            CloseReason::Failed { error } => return Err(error.into()),
            CloseReason::Cancelled => "cancelled",
            CloseReason::Completed { stop_reason } => match stop_reason {
                StopReason::MaxTokens | StopReason::ContextExceeded => "max_tokens",
                StopReason::Refusal => "refusal",
                _ => "end_turn",
            },
        };
        Ok(json!({"stopReason": reason}))
    }

    fn ledger(
        &self,
        session: &Session,
        id: &str,
        budget: bh_config::BudgetSettings,
        price: Option<bh_types::Price>,
    ) -> Option<crate::run_context::Ledger> {
        let store = self.app.history()?;
        let mut state = session.state();
        let ledger = state.ledger.get_or_insert_with(|| {
            crate::run_context::Ledger::new(Arc::clone(store), id.to_owned(), false, budget, None)
        });
        ledger.budget = budget;
        ledger.set_price(price);
        Some(ledger.clone())
    }

    async fn close(&self) {
        let sessions: Vec<(String, Arc<Session>)> = self.sessions().drain().collect();
        for (_, session) in &sessions {
            if let Some(cancel) = &session.state().active {
                cancel.cancel();
            }
        }
        self.waiting().clear();
        let deadline = tokio::time::Instant::now() + CLOSE_WAIT;
        for (id, session) in sessions {
            while session.state().active.is_some() && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            session.extensions.mcp().sync(&[], None).await;
            self.app.approvals().forget(&id);
            crate::images::register(&id, None);
            crate::context_compaction::forget_summary(&id);
            bh_tools::forget_shells(&id).await;
            bh_tools::reset_session(&id);
        }
        bh_tools::shutdown_browsers().await;
    }
}

fn initialize() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "agentInfo": {
            "name": "barry",
            "title": "Barry Harness",
            "version": env!("CARGO_PKG_VERSION")
        },
        "agentCapabilities": {
            "loadSession": false,
            "promptCapabilities": {"image": true, "audio": false, "embeddedContext": true},
            "mcpCapabilities": {"http": true, "sse": false}
        },
        "authMethods": []
    })
}

fn project(root: &Path) -> ProjectContext {
    ProjectContext::Open(bh_config::ProjectEntry {
        id: "editor".to_owned(),
        name: root.file_name().map_or_else(
            || root.to_string_lossy().into_owned(),
            |name| name.to_string_lossy().into_owned(),
        ),
        path: root.to_string_lossy().into_owned(),
    })
}

fn servers(given: &Value) -> Result<Vec<McpServerSpec>, Failure> {
    let mut found: Vec<McpServerSpec> = Vec::new();
    for server in given.as_array().into_iter().flatten() {
        let name = server["name"].as_str().unwrap_or("server");
        let mut id: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .take(24)
            .collect();
        id = format!("editor-{}", id.trim_matches('-'));
        if found.iter().any(|known| known.id == id) {
            id = format!("{id}-{}", found.len());
        }
        let transport = match server["type"].as_str() {
            None | Some("stdio") => "stdio",
            Some("http") => "http",
            Some(other) => {
                return Err(Failure::params(format!(
                    "The MCP server {name} uses {other}, which Barry does not support."
                )));
            }
        };
        let list = |key: &str| server.get(key).cloned().unwrap_or_else(|| json!([]));
        let spec: McpServerSpec = serde_json::from_value(json!({
            "id": id,
            "name": name,
            "transport": transport,
            "command": server["command"].as_str().unwrap_or_default(),
            "args": list("args"),
            "env": list("env"),
            "url": server["url"].as_str().unwrap_or_default(),
            "headers": list("headers")
        }))
        .map_err(|error| Failure::params(format!("The MCP server {name} is not valid: {error}")))?;
        spec.validate().map_err(Failure::params)?;
        found.push(spec);
    }
    Ok(found)
}

fn content(prompt: &Value) -> Result<(String, Vec<Attachment>), Failure> {
    let mut parts: Vec<String> = Vec::new();
    let mut attachments = Vec::new();
    for block in prompt.as_array().into_iter().flatten() {
        let field = |key: &str| block[key].as_str().unwrap_or_default();
        match field("type") {
            "text" => parts.push(field("text").to_owned()),
            "resource_link" => parts.push(format!("[{}]({})", field("name"), field("uri"))),
            "resource" => {
                let resource = &block["resource"];
                let uri = resource["uri"].as_str().unwrap_or_default();
                let Some(text) = resource["text"].as_str() else {
                    return Err(Failure::params(format!("{uri} is not a text resource.")));
                };
                parts.push(format!("<context uri={uri:?}>\n{text}\n</context>"));
            }
            "image" => attachments.push(Attachment::Inline {
                name: "image".to_owned(),
                media_type: field("mimeType").to_owned(),
                data: field("data").to_owned(),
            }),
            other => {
                return Err(Failure::params(format!(
                    "Barry cannot read {other:?} content."
                )));
            }
        }
    }
    let text = parts.join("\n\n");
    if text.trim().is_empty() && attachments.is_empty() {
        return Err(Failure::params("The prompt is empty."));
    }
    Ok((text, attachments))
}

#[cfg(test)]
mod tests {
    use std::{
        convert::Infallible,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use axum::{
        Json, Router,
        body::Body,
        extract::State,
        http::StatusCode,
        response::{IntoResponse as _, Response},
        routing::post,
    };
    use bh_types::ipc::{StreamFrame, ToolDecision, ToolPreview};
    use futures_util::{StreamExt as _, stream};
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, DuplexStream};

    use super::{Sink, content, offered, serve, servers, updates};
    use crate::{commands::AppState, turn::FrameSink as _};

    type Asked = Arc<Mutex<Vec<Value>>>;

    struct Editor {
        lines: tokio::io::Lines<BufReader<DuplexStream>>,
        input: DuplexStream,
    }

    impl Editor {
        async fn send(&mut self, message: Value) {
            let line = format!("{message}\n");
            self.input.write_all(line.as_bytes()).await.unwrap();
        }

        async fn receive(&mut self) -> Value {
            let line = tokio::time::timeout(Duration::from_secs(30), self.lines.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            serde_json::from_str(&line).unwrap()
        }

        async fn prompt(&mut self, id: u64, session: &str, text: &str) {
            self.send(json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "session/prompt",
                "params": {"sessionId": session, "prompt": [{"type": "text", "text": text}]}
            }))
            .await;
        }

        async fn answer(&mut self, id: u64) -> (Value, String) {
            let mut said = String::new();
            loop {
                let message = self.receive().await;
                if message["id"] == id {
                    return (message, said);
                }
                let update = &message["params"]["update"];
                if update["sessionUpdate"] == "agent_message_chunk" {
                    said.push_str(update["content"]["text"].as_str().unwrap());
                }
            }
        }

        async fn ask(&mut self, method: &str, params: Value) -> Value {
            self.send(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
                .await;
            self.receive().await
        }
    }

    async fn model(State(asked): State<Asked>, Json(body): Json<Value>) -> Response {
        let messages = body["messages"].as_array().unwrap().clone();
        let last = messages.last().unwrap().to_string();
        asked.lock().unwrap().push(body);
        if last.contains("fail") {
            let error = json!({"error": {"message": "the model said no"}});
            return (StatusCode::BAD_REQUEST, Json(error)).into_response();
        }
        let start = "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello\"}}]}\n\n";
        let end = "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        let first = stream::once(async move { Ok::<_, Infallible>(start) });
        let body = if last.contains("hang") {
            Body::from_stream(first.chain(stream::pending()))
        } else {
            Body::from_stream(first.chain(stream::once(async move { Ok(end) })))
        };
        ([("content-type", "text/event-stream")], body).into_response()
    }

    async fn chatting(root: &std::path::Path) -> (Editor, String, Asked) {
        let asked = Asked::default();
        let router = Router::new()
            .route("/v1/chat/completions", post(model))
            .with_state(Arc::clone(&asked));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
        let provider = serde_json::from_value(json!({
            "id": "fake", "name": "Fake", "group": "local",
            "base_url": format!("http://{address}/v1"),
            "protocol": "openai_chat", "auth": {"kind": "none"},
            "models": {"kind": "static"}, "static_models": ["fake-model"],
            "credential_key": "fake"
        }))
        .unwrap();
        let settings = bh_config::Settings {
            provider: "fake".to_owned(),
            model: "fake-model".to_owned(),
            permission_mode: "deny".to_owned(),
            custom_providers: vec![provider],
            ..bh_config::Settings::default()
        };
        let app = AppState::with_history(Err("not needed".to_owned()))
            .with_settings(root.join("settings.json"), settings);
        let mut editor = open_with(app);
        let made = editor
            .ask("session/new", json!({"cwd": root.to_string_lossy()}))
            .await;
        assert_eq!(made["result"]["modes"]["currentModeId"], "deny");
        let session = made["result"]["sessionId"].as_str().unwrap().to_owned();
        (editor, session, asked)
    }

    fn open() -> Editor {
        open_with(AppState::with_history(Err("not needed".to_owned())))
    }

    fn open_with(app: AppState) -> Editor {
        let (input, theirs) = tokio::io::duplex(65_536);
        let (ours, output) = tokio::io::duplex(65_536);
        tokio::spawn(serve(app, None, None, theirs, output));
        Editor {
            lines: BufReader::new(ours).lines(),
            input,
        }
    }

    #[tokio::test]
    async fn an_editor_can_open_a_session_and_change_its_mode() {
        let mut editor = open();
        let hello = editor
            .ask("initialize", json!({"protocolVersion": 1}))
            .await;
        assert_eq!(hello["result"]["protocolVersion"], 1);
        assert_eq!(hello["result"]["agentCapabilities"]["loadSession"], false);
        let refused = editor.ask("session/new", json!({"cwd": "relative"})).await;
        assert_eq!(refused["error"]["code"], -32602);
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().to_string_lossy();
        let made = editor
            .ask("session/new", json!({"cwd": cwd, "mcpServers": []}))
            .await;
        let session = made["result"]["sessionId"].as_str().unwrap().to_owned();
        assert_eq!(made["result"]["modes"]["availableModes"][0]["id"], "ask");
        let params = json!({"sessionId": session, "modeId": "plan"});
        let changed = editor.ask("session/set_mode", params).await;
        assert_eq!(changed["result"], json!({}));
        let params = json!({"sessionId": session, "modeId": "wild"});
        let changed = editor.ask("session/set_mode", params).await;
        assert_eq!(changed["error"]["code"], -32602);
        let params = json!({"sessionId": session, "prompt": []});
        let empty = editor.ask("session/prompt", params).await;
        assert_eq!(empty["error"]["message"], "The prompt is empty.");
        let unknown = editor
            .ask("session/prompt", json!({"sessionId": "x"}))
            .await;
        assert_eq!(unknown["error"]["message"], "Unknown session.");
        let missing = editor.ask("session/dance", json!({})).await;
        assert_eq!(missing["error"]["code"], -32601);
        editor.input.write_all(b"not json\n").await.unwrap();
        assert_eq!(editor.receive().await["error"]["code"], -32700);
    }

    #[tokio::test]
    async fn a_conversation_goes_on_after_a_failed_answer() {
        let root = tempfile::tempdir().unwrap();
        let (mut editor, session, asked) = chatting(root.path()).await;
        editor.prompt(10, &session, "first question").await;
        let (done, said) = editor.answer(10).await;
        assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
        assert_eq!(said, "Hello");
        editor.prompt(11, &session, "please fail").await;
        let (failed, _) = editor.answer(11).await;
        assert_eq!(failed["error"]["code"], -32603, "{failed}");
        editor.prompt(12, &session, "second question").await;
        let (done, _) = editor.answer(12).await;
        assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
        let last = asked.lock().unwrap().last().unwrap()["messages"].to_string();
        assert!(last.contains("first question"), "{last}");
        assert!(last.contains("Hello"), "{last}");
    }

    #[tokio::test]
    async fn an_answer_can_be_stopped_and_blocks_a_second_prompt() {
        let root = tempfile::tempdir().unwrap();
        let (mut editor, session, _) = chatting(root.path()).await;
        editor.prompt(10, &session, "please hang").await;
        while editor.receive().await["params"]["update"]["sessionUpdate"] != "agent_message_chunk" {
        }
        editor.prompt(11, &session, "another").await;
        let (busy, _) = editor.answer(11).await;
        assert_eq!(busy["error"]["message"], "The session is still answering.");
        editor
            .send(json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}))
            .await;
        let (stopped, _) = editor.answer(10).await;
        assert_eq!(stopped["result"]["stopReason"], "cancelled", "{stopped}");
        editor.prompt(12, &session, "go on").await;
        let (done, said) = editor.answer(12).await;
        assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
        assert_eq!(said, "Hello");
    }

    #[tokio::test]
    async fn an_approval_without_a_clear_yes_is_denied() {
        let (server, mut outgoing) = bare();
        let answers = [
            json!({"result": {"outcome": {"outcome": "cancelled"}}}),
            json!({"result": {"outcome": {"outcome": "selected", "optionId": "sure"}}}),
            json!({"error": {"code": -32000, "message": "closed"}}),
        ];
        for mut answer in answers {
            let waiting = Arc::clone(&server);
            let decision =
                tokio::spawn(async move { waiting.permission("s", "run_shell", json!({})).await });
            let asked = outgoing.recv().await.unwrap();
            answer["id"] = asked["id"].clone();
            Arc::clone(&server).receive(&answer);
            assert_eq!(decision.await.unwrap(), ToolDecision::Deny, "{answer}");
        }
        let waiting = Arc::clone(&server);
        let decision =
            tokio::spawn(async move { waiting.permission("s", "run_shell", json!({})).await });
        outgoing.recv().await.unwrap();
        server.close().await;
        assert_eq!(decision.await.unwrap(), ToolDecision::Deny);
    }

    fn bare() -> (
        Arc<super::Server>,
        tokio::sync::mpsc::UnboundedReceiver<Value>,
    ) {
        let (out, outgoing) = tokio::sync::mpsc::unbounded_channel();
        let server = Arc::new(super::Server {
            app: AppState::with_history(Err("not needed".to_owned())),
            todos: crate::todos::Todos::default(),
            provider: None,
            model: None,
            sessions: std::sync::Mutex::default(),
            waiting: std::sync::Mutex::default(),
            next: std::sync::atomic::AtomicU64::new(1),
            out,
        });
        (server, outgoing)
    }

    #[tokio::test]
    async fn an_approval_is_answered_by_the_editor() {
        let (server, mut outgoing) = bare();
        let root = tempfile::tempdir().unwrap();
        let made = server
            .create(&json!({"cwd": root.path().to_string_lossy()}))
            .ok()
            .unwrap();
        let id = made["sessionId"].as_str().unwrap().to_owned();
        let session = Arc::clone(&server.sessions()[&id]);
        "plan".clone_into(&mut session.state().mode);
        let sink = Sink {
            server: Arc::clone(&server),
            session: Arc::clone(&session),
            id: id.clone(),
            view: std::sync::Mutex::new(updates::View::new(root.path().to_path_buf(), 1)),
        };
        for (name, option, expected) in [
            ("run_shell", "always", ToolDecision::AllowSession),
            ("run_shell", "reject", ToolDecision::Deny),
            ("plan_ready", "allow", ToolDecision::Allow),
        ] {
            let decision = server.app.approvals().request(&id, "call");
            sink.send(StreamFrame::Approval {
                call_id: "call".to_owned(),
                name: name.to_owned(),
                preview: ToolPreview::default(),
                parts: Vec::new(),
            })
            .unwrap();
            let asked = outgoing.recv().await.unwrap();
            assert_eq!(asked["method"], "session/request_permission");
            assert_eq!(asked["params"]["toolCall"]["toolCallId"], "1:call");
            let answer = json!({"outcome": {"outcome": "selected", "optionId": option}});
            Arc::clone(&server).receive(&json!({"id": asked["id"], "result": answer}));
            assert_eq!(decision.await.unwrap(), expected);
        }
        let update = outgoing.recv().await.unwrap();
        assert_eq!(update["params"]["update"]["currentModeId"], "ask");
        assert_eq!(session.state().mode, "ask");
    }

    #[test]
    fn prompt_parts_and_servers_are_read() {
        let (text, images) = content(&json!([
            {"type": "text", "text": "Look at"},
            {"type": "resource_link", "name": "a.rs", "uri": "file:///a.rs"},
            {"type": "resource", "resource": {"uri": "file:///b.rs", "text": "fn b() {}"}},
            {"type": "image", "mimeType": "image/png", "data": "AA=="}
        ]))
        .ok()
        .unwrap();
        assert!(text.contains("[a.rs](file:///a.rs)"), "{text}");
        assert!(text.contains("fn b() {}"), "{text}");
        assert_eq!(images.len(), 1);
        assert!(content(&json!([{"type": "audio"}])).is_err());
        let found = servers(&json!([
            {"name": "My Files", "command": "files", "args": ["-x"], "env": [{"name": "A", "value": "1"}]},
            {"name": "My Files", "type": "http", "url": "https://example.org/mcp", "headers": []}
        ]))
        .ok()
        .unwrap();
        assert_eq!(found[0].id, "editor-my-files");
        assert_eq!(found[1].id, "editor-my-files-1");
        assert_eq!(found[0].env[0].value, "1");
        assert!(servers(&json!([{"name": "x", "type": "sse", "url": "https://a.b"}])).is_err());
    }

    #[test]
    fn tools_that_need_the_window_are_left_out() {
        for name in [
            "read_file",
            "run_shell",
            "terminal_open",
            "todo_write",
            "plan_ready",
        ] {
            assert!(offered(name), "{name}");
        }
        for name in ["task_background", "question", "session_move", "delegate"] {
            assert!(!offered(name), "{name}");
        }
    }
}
