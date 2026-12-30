use std::{collections::VecDeque, path::Path, sync::Arc, time::Duration};

use bh_provider::{
    BlockKind, CacheCapabilities, CacheMode, Provider, ProviderCapabilities, ProviderError,
    ProviderEvent, ProviderRequest, ProviderStream, ReasoningDisplay, TimeoutPhase, plain_system,
    plain_transcript,
};
use bh_types::{ContentBlock, Effort, ErrorCode, ProviderKind, StopReason, TextBlock, Usage};
use futures_util::{StreamExt, future::BoxFuture, stream};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{AppServer, CodexError, DISABLED_FEATURES, Incoming};

const CONTEXT_WINDOW: u64 = 258_000;
const MAX_OUTPUT_TOKENS: u32 = 64_000;
const CLI_EFFORTS: [Effort; 5] = [
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
    Effort::Max,
];
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const REFUSAL: &str = "Tools are handled by the app, not by Codex.";

pub struct CodexCliProvider {
    idle: bh_provider::SessionSlot<State>,
    program: std::path::PathBuf,
}

impl CodexCliProvider {
    pub fn new(program: std::path::PathBuf) -> Self {
        Self {
            program,
            idle: bh_provider::SessionSlot::default(),
        }
    }
}

fn cli_effort(effort: Effort) -> Option<String> {
    CLI_EFFORTS
        .contains(&effort)
        .then(|| effort.name().to_owned())
}

fn number(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

pub(crate) fn usage_of(breakdown: &Value) -> Usage {
    let cached = number(breakdown, "cachedInputTokens");
    let written = number(breakdown, "cacheWriteInputTokens");
    Usage {
        input_tokens: number(breakdown, "inputTokens")
            .saturating_sub(cached)
            .saturating_sub(written),
        output_tokens: number(breakdown, "outputTokens"),
        cache_read_tokens: cached,
        cache_write_5m_tokens: written,
        cache_write_1h_tokens: 0,
        reasoning_tokens: number(breakdown, "reasoningOutputTokens"),
        cost_micros: None,
    }
}

pub(crate) fn failure(text: &str) -> ProviderError {
    let lowered = text.to_lowercase();
    if lowered.contains("usage limit")
        || lowered.contains("usage_limit")
        || lowered.contains("rate limit")
        || lowered.contains("rate_limit")
    {
        return ProviderError::UsageLimit {
            message: text.to_owned(),
            reset_at: None,
        };
    }
    if lowered.contains("not logged in")
        || lowered.contains("not signed in")
        || lowered.contains("unauthorized")
        || lowered.contains("log in")
        || lowered.contains("sign in")
        || lowered.contains("authentication")
    {
        return ProviderError::Auth {
            message: "Codex is not signed in. Run codex login, then try again.".to_owned(),
        };
    }
    ProviderError::Reported {
        code: ErrorCode::ProviderProtocol,
        message: if text.is_empty() {
            "Codex ended the turn with an error.".to_owned()
        } else {
            text.to_owned()
        },
    }
}

fn transport(error: &CodexError) -> ProviderError {
    match error {
        CodexError::TimedOut => ProviderError::Timeout {
            phase: TimeoutPhase::FirstEvent,
        },
        CodexError::Rejected(message) => failure(message),
        other => ProviderError::Transport {
            message: other.to_string(),
        },
    }
}

pub(crate) fn thread_config(mcp_servers: &[String]) -> Value {
    let mut features = Map::new();
    for feature in DISABLED_FEATURES {
        features.insert((*feature).to_owned(), Value::Bool(false));
    }
    let mut servers = Map::new();
    for name in mcp_servers {
        servers.insert(name.clone(), json!({ "enabled": false }));
    }
    json!({
        "web_search": "disabled",
        "tools": {
            "experimental_request_user_input": { "enabled": false },
            "update_plan": { "enabled": false }
        },
        "features": features,
        "mcp_servers": servers
    })
}

fn mcp_names(response: &Value) -> Result<Vec<String>, ProviderError> {
    response
        .pointer("/config/mcp_servers")
        .and_then(Value::as_object)
        .map(|servers| servers.keys().cloned().collect())
        .ok_or_else(|| ProviderError::Reported {
            code: ErrorCode::ConfigInvalid,
            message: "Could not verify the Codex MCP server list. The message was not sent."
                .to_owned(),
        })
}

fn summary_mode(display: ReasoningDisplay) -> &'static str {
    match display {
        ReasoningDisplay::Summarized => "concise",
        ReasoningDisplay::Omitted => "none",
    }
}

struct State {
    events: mpsc::Receiver<Incoming>,
    server: Arc<AppServer>,
    thread_id: String,
    turn_id: String,
    items: Vec<String>,
    started: Vec<u32>,
    usage: Usage,
    pending: VecDeque<Result<ProviderEvent, ProviderError>>,
    display: ReasoningDisplay,
    finished: bool,
    cancel: CancellationToken,
}

impl State {
    fn index_of(&mut self, item_id: &str) -> u32 {
        let position = self
            .items
            .iter()
            .position(|known| known == item_id)
            .unwrap_or_else(|| {
                self.items.push(item_id.to_owned());
                self.items.len() - 1
            });
        u32::try_from(position).unwrap_or(u32::MAX)
    }

    fn open(&mut self, index: u32, kind: BlockKind) {
        if !self.started.contains(&index) {
            self.started.push(index);
            self.pending
                .push_back(Ok(ProviderEvent::BlockStart { index, kind }));
        }
    }

    fn finish(&mut self, turn: &Value) {
        self.finished = true;
        match turn.get("status").and_then(Value::as_str) {
            Some("completed") => {
                let usage = self.usage;
                self.pending
                    .push_back(Ok(ProviderEvent::UsageUpdate { usage }));
                self.pending.push_back(Ok(ProviderEvent::MessageStop {
                    stop_reason: StopReason::EndTurn,
                    raw_stop: None,
                    usage,
                }));
            }
            Some("interrupted") => self.pending.push_back(Err(ProviderError::Cancelled)),
            _ => {
                let message = turn
                    .get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let detail = turn
                    .get("error")
                    .and_then(|error| error.get("codexErrorInfo"))
                    .map_or_else(String::new, Value::to_string);
                self.pending
                    .push_back(Err(failure(format!("{message} {detail}").trim())));
            }
        }
    }

    fn notification(&mut self, method: &str, params: &Value) {
        if params
            .get("threadId")
            .and_then(Value::as_str)
            .is_some_and(|id| id != self.thread_id)
            || params
                .get("turnId")
                .and_then(Value::as_str)
                .is_some_and(|id| !self.turn_id.is_empty() && id != self.turn_id)
        {
            return;
        }
        match method {
            "item/agentMessage/delta" => {
                let item = params.get("itemId").and_then(Value::as_str).unwrap_or("");
                let index = self.index_of(item);
                self.open(index, BlockKind::Text);
                let text = params
                    .get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                self.pending
                    .push_back(Ok(ProviderEvent::TextDelta { index, text }));
            }
            "item/reasoning/summaryTextDelta" if self.display == ReasoningDisplay::Summarized => {
                let item = params.get("itemId").and_then(Value::as_str).unwrap_or("");
                let index = self.index_of(item);
                self.open(index, BlockKind::Reasoning);
                let text = params
                    .get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                self.pending
                    .push_back(Ok(ProviderEvent::ReasoningSummaryDelta { index, text }));
            }
            "item/completed" => {
                let item = params.get("item").unwrap_or(&Value::Null);
                if item.get("type").and_then(Value::as_str) == Some("agentMessage") {
                    let id = item.get("id").and_then(Value::as_str).unwrap_or("");
                    let text = item
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let index = self.index_of(id);
                    self.open(index, BlockKind::Text);
                    self.pending.push_back(Ok(ProviderEvent::BlockDone {
                        index,
                        block: ContentBlock::Text(TextBlock { text }),
                    }));
                }
            }
            "thread/tokenUsage/updated" => {
                if let Some(last) = params.get("tokenUsage").and_then(|usage| usage.get("last")) {
                    self.usage = usage_of(last);
                }
            }
            "turn/completed" => {
                if let Some(turn) = params.get("turn")
                    && turn
                        .get("id")
                        .and_then(Value::as_str)
                        .is_none_or(|id| self.turn_id.is_empty() || id == self.turn_id)
                {
                    self.finish(turn);
                }
            }
            _ => {}
        }
    }

    async fn next(&mut self) -> Option<Result<ProviderEvent, ProviderError>> {
        let deadline = tokio::time::Instant::now() + STREAM_IDLE_TIMEOUT;
        loop {
            if let Some(item) = self.pending.pop_front() {
                return Some(item);
            }
            if self.finished {
                return None;
            }
            let event = tokio::select! {
                biased;
                () = self.cancel.cancelled() => {
                    self.finished = true;
                    let _ = self
                        .server
                        .request(
                            "turn/interrupt",
                            json!({ "threadId": self.thread_id, "turnId": self.turn_id }),
                            Duration::from_secs(5),
                        )
                        .await;
                    return Some(Err(ProviderError::Cancelled));
                }
                () = tokio::time::sleep_until(deadline) => {
                    self.finished = true;
                    return Some(Err(ProviderError::Timeout { phase: TimeoutPhase::Idle }));
                }
                event = self.events.recv() => event,
            };
            match event {
                None | Some(Incoming::Closed) => {
                    self.finished = true;
                    return Some(Err(ProviderError::TruncatedStream));
                }
                Some(Incoming::Request { id, .. }) => {
                    if let Err(error) = self.server.refuse(&id, REFUSAL).await {
                        self.finished = true;
                        return Some(Err(transport(&error)));
                    }
                }
                Some(Incoming::Notification { method, params }) => {
                    self.notification(&method, &params);
                }
            }
        }
    }
}

async fn open_turn(
    program: &Path,
    request: &ProviderRequest,
    prompt: &str,
) -> Result<State, ProviderError> {
    let (server, events) = AppServer::connect(program)
        .await
        .map_err(|error| transport(&error))?;
    let config = server
        .request(
            "config/read",
            json!({"includeLayers": false}),
            REQUEST_TIMEOUT,
        )
        .await
        .map_err(|error| transport(&error))?;
    let mcp_servers = mcp_names(&config)?;
    let thread = server
        .request(
            "thread/start",
            json!({
                "ephemeral": true,
                "baseInstructions": plain_system(&request.system),
                "environments": [],
                "approvalPolicy": "untrusted",
                "sandbox": "read-only",
                "model": request.model,
                "cwd": std::env::temp_dir().to_string_lossy(),
                "config": thread_config(&mcp_servers)
            }),
            REQUEST_TIMEOUT,
        )
        .await
        .map_err(|error| transport(&error))?;
    let thread_id = thread
        .get("thread")
        .and_then(|thread| thread.get("id"))
        .and_then(Value::as_str)
        .ok_or_else(|| ProviderError::Transport {
            message: "Codex did not return a thread.".to_owned(),
        })?
        .to_owned();
    start_turn(server, events, thread_id, request, prompt).await
}

async fn start_turn(
    server: Arc<AppServer>,
    events: mpsc::Receiver<Incoming>,
    thread_id: String,
    request: &ProviderRequest,
    prompt: &str,
) -> Result<State, ProviderError> {
    let mut params = json!({
        "threadId": thread_id,
        "summary": summary_mode(request.reasoning.display),
        "input": [{ "type": "text", "text": prompt, "text_elements": [] }]
    });
    if let Some(effort) = cli_effort(request.reasoning.effort) {
        params["effort"] = Value::String(effort);
    }
    let turn = server
        .request("turn/start", params, REQUEST_TIMEOUT)
        .await
        .map_err(|error| transport(&error))?;
    let turn_id = turn
        .get("turn")
        .and_then(|turn| turn.get("id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let mut state = State {
        events,
        server,
        thread_id: thread_id.clone(),
        turn_id,
        items: Vec::new(),
        started: Vec::new(),
        usage: Usage::default(),
        pending: VecDeque::new(),
        display: request.reasoning.display,
        finished: false,
        cancel: CancellationToken::new(),
    };
    state.pending.push_back(Ok(ProviderEvent::MessageStart {
        id: thread_id,
        model: request.model.clone(),
        usage: Usage::default(),
    }));
    Ok(state)
}

impl Provider for CodexCliProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAi
    }

    fn capabilities(&self, _model: &str) -> ProviderCapabilities {
        ProviderCapabilities {
            context_window: Some(CONTEXT_WINDOW),
            max_output_tokens: MAX_OUTPUT_TOKENS,
            efforts: CLI_EFFORTS.to_vec(),
            reasoning_display: vec![ReasoningDisplay::Summarized, ReasoningDisplay::Omitted],
            tools: false,
            parallel_tool_calls: false,
            vision_input: false,
            cache: CacheCapabilities {
                mode: CacheMode::ProviderManaged,
                max_breakpoints: 0,
                min_prefix_tokens: 0,
                ttls: Vec::new(),
                lookback_blocks: 0,
            },
            streaming_tool_args: false,
        }
    }

    fn stream(
        &self,
        request: ProviderRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
        Box::pin(async move {
            let chain = request.cache.chain.filter(|_| request.cache.enabled);
            let previous = self
                .idle
                .take(chain)
                .filter(|state| !state.events.is_closed() && !state.cancel.is_cancelled());
            let messages = if previous.is_some() {
                request
                    .messages
                    .last_chunk::<1>()
                    .map_or(&[][..], |m| m.as_slice())
            } else {
                &request.messages
            };
            let prompt = plain_transcript(messages);
            if prompt.is_empty() {
                return Err(ProviderError::InvalidRequest {
                    reason: "there is no message to send".to_owned(),
                });
            }
            let opening = async {
                if let Some(state) = previous {
                    start_turn(
                        state.server,
                        state.events,
                        state.thread_id,
                        &request,
                        &prompt,
                    )
                    .await
                } else {
                    open_turn(&self.program, &request, &prompt).await
                }
            };
            let mut state = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(ProviderError::Cancelled),
                result = opening => result?,
            };
            state.cancel = cancel;
            let idle = self.idle.clone();
            let events = stream::unfold(Some(state), move |state| {
                let idle = idle.clone();
                async move {
                    let mut state = state?;
                    let item = state.next().await?;
                    if matches!(item, Ok(ProviderEvent::MessageStop { .. }))
                        && !state.cancel.is_cancelled()
                    {
                        idle.save(chain, state);
                        Some((item, None))
                    } else {
                        Some((item, Some(state)))
                    }
                }
            });
            Ok(bh_provider::limit_unmetered_output(
                events.boxed(),
                request.max_output_tokens,
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use bh_provider::ProviderError;
    use bh_types::{ContentBlock, Effort, Message, Role, TextBlock};
    use serde_json::json;

    use super::{cli_effort, failure, thread_config, usage_of};

    #[test]
    fn only_an_explicit_server_map_allows_a_turn() {
        for response in [
            json!({}),
            json!({"config": {}}),
            json!({"config":{"mcp_servers":[]}}),
        ] {
            assert!(super::mcp_names(&response).is_err());
        }
        let response = json!({"config":{"mcp_servers":{}}});
        assert!(super::mcp_names(&response).is_ok_and(|names| names.is_empty()));
        let response = json!({"config":{"mcp_servers":{"local":{}}}});
        assert!(super::mcp_names(&response).is_ok_and(|names| names == ["local"]));
    }

    #[test]
    fn each_turn_overrides_the_previous_summary_mode() {
        assert_eq!(
            super::summary_mode(super::ReasoningDisplay::Omitted),
            "none"
        );
        assert_eq!(
            super::summary_mode(super::ReasoningDisplay::Summarized),
            "concise"
        );
    }

    fn message(role: Role, text: &str) -> Message {
        Message {
            role,
            blocks: vec![ContentBlock::Text(TextBlock {
                text: text.to_owned(),
            })],
            origin: None,
        }
    }

    fn request_for(model: String) -> bh_provider::ProviderRequest {
        use bh_provider::{CachePlan, ReasoningConfig, ReasoningDisplay};
        use bh_types::{Stability, SystemPrompt, SystemSegment};

        bh_provider::ProviderRequest {
            model,
            system: SystemPrompt {
                segments: vec![SystemSegment {
                    text: "Always answer with exactly the word PINEAPPLE.".to_owned(),
                    stability: Stability::Static,
                }],
            },
            messages: vec![message(Role::User, "hi")],
            tools: Vec::new(),
            max_output_tokens: 1000,
            reasoning: ReasoningConfig {
                effort: Effort::Low,
                display: ReasoningDisplay::Omitted,
            },
            cache: CachePlan::default(),
        }
    }

    #[tokio::test]
    async fn cancellation_prevents_starting_the_command() {
        use bh_provider::Provider;

        let provider = super::CodexCliProvider::new(std::path::PathBuf::new());
        let cancel = super::CancellationToken::new();
        cancel.cancel();
        let result = provider.stream(request_for("gpt-5".into()), cancel).await;
        assert!(matches!(result, Err(ProviderError::Cancelled)));
    }

    #[tokio::test]
    #[ignore = "needs Codex installed and signed in"]
    async fn the_installed_command_streams_a_reply_through_the_provider() {
        use bh_provider::{Provider, ProviderEvent};
        use futures_util::StreamExt;
        use tokio_util::sync::CancellationToken;

        let program = crate::locate().expect("codex is installed");
        let model = crate::models(&program)
            .await
            .unwrap()
            .into_iter()
            .next()
            .expect("a model is listed")
            .id;
        let provider = super::CodexCliProvider::new(program);
        let request = request_for(model);
        let mut events = provider
            .stream(request, CancellationToken::new())
            .await
            .unwrap();
        let mut text = String::new();
        let mut stopped = false;
        while let Some(event) = events.next().await {
            match event.unwrap() {
                ProviderEvent::TextDelta { text: part, .. } => text.push_str(&part),
                ProviderEvent::MessageStop { .. } => stopped = true,
                _ => {}
            }
        }
        assert!(stopped);
        assert_eq!(text.trim(), "PINEAPPLE");
    }

    #[test]
    fn cached_tokens_are_not_counted_twice_in_the_input() {
        let usage = usage_of(&json!({
            "inputTokens": 100,
            "cachedInputTokens": 60,
            "cacheWriteInputTokens": 10,
            "outputTokens": 25,
            "reasoningOutputTokens": 5
        }));
        assert_eq!(usage.input_tokens, 30);
        assert_eq!(usage.cache_read_tokens, 60);
        assert_eq!(usage.cache_write_5m_tokens, 10);
        assert_eq!(usage.output_tokens, 25);
        assert_eq!(usage.reasoning_tokens, 5);
        assert_eq!(usage.total_input(), 100);
    }

    #[test]
    fn only_the_levels_the_command_knows_are_passed() {
        assert_eq!(cli_effort(Effort::Max).as_deref(), Some("max"));
        assert_eq!(cli_effort(Effort::None), None);
        assert_eq!(cli_effort(Effort::Minimal), None);
    }

    #[test]
    fn a_failed_turn_maps_to_the_right_error() {
        assert!(matches!(
            failure("You have hit your usage limit"),
            ProviderError::UsageLimit { .. }
        ));
        assert!(matches!(
            failure("Please log in again"),
            ProviderError::Auth { .. }
        ));
        assert!(matches!(failure(""), ProviderError::Reported { .. }));
    }

    #[test]
    fn the_thread_turns_off_every_tool_and_every_configured_mcp_server() {
        let config = thread_config(&["rea".to_owned()]);
        assert_eq!(config["web_search"], "disabled");
        assert_eq!(config["features"]["unified_exec"], false);
        assert_eq!(config["features"]["apps"], false);
        assert_eq!(config["mcp_servers"]["rea"]["enabled"], false);
    }
}
