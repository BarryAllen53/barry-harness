use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use bh_provider::{
    BlockKind, CacheCapabilities, CacheMode, Provider, ProviderCapabilities, ProviderError,
    ProviderEvent, ProviderRequest, ProviderStream, ReasoningDisplay, TimeoutPhase, plain_system,
    plain_transcript,
};
use bh_types::{ContentBlock, Effort, ErrorCode, ProviderKind, StopReason, TextBlock, Usage};
use futures_util::{StreamExt, future::BoxFuture, stream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{
    CliEvent, CliEventKind, CliUsage, PermissionAnswer, Session, SessionConfig, event::LimitWindow,
};

static FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClaudeLive {
    pub model: Option<String>,
    pub requested: Option<String>,
    pub context_window: Option<u64>,
    pub five_hour: Option<LimitWindow>,
    pub seven_day: Option<LimitWindow>,
}

static LIVE: std::sync::Mutex<ClaudeLive> = std::sync::Mutex::new(ClaudeLive {
    model: None,
    requested: None,
    context_window: None,
    five_hour: None,
    seven_day: None,
});

pub fn live() -> ClaudeLive {
    LIVE.lock().map_or_else(
        |poisoned| poisoned.into_inner().clone(),
        |live| live.clone(),
    )
}

fn update_live(change: impl FnOnce(&mut ClaudeLive)) {
    if let Ok(mut live) = LIVE.lock() {
        change(&mut live);
    }
}

const CONTEXT_WINDOW: u64 = 200_000;
const MAX_OUTPUT_TOKENS: u32 = 64_000;
const CLI_EFFORTS: [Effort; 5] = [
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
    Effort::Max,
];

pub struct ClaudeCliProvider {
    idle: bh_provider::SessionSlot<State>,
    program: PathBuf,
}

impl ClaudeCliProvider {
    pub fn new(program: PathBuf) -> Self {
        Self {
            program,
            idle: bh_provider::SessionSlot::default(),
        }
    }
}

struct TempFile(PathBuf);

impl TempFile {
    fn system_prompt(request: &ProviderRequest) -> Result<Self, ProviderError> {
        Self::create(&plain_system(&request.system)).map_err(|error| ProviderError::Transport {
            message: format!("the system prompt could not be written: {error}"),
        })
    }

    fn create(contents: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "barry-claude-system-{}-{}.txt",
            std::process::id(),
            FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, contents)?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn multimodal_transcript(messages: &[bh_types::Message]) -> Option<Vec<serde_json::Value>> {
    use serde_json::json;
    if !messages
        .iter()
        .flat_map(|message| &message.blocks)
        .any(|block| matches!(block, ContentBlock::Image(_)))
    {
        return None;
    }
    let mut content = Vec::new();
    for message in messages {
        let role = match message.role {
            bh_types::Role::User => "user",
            bh_types::Role::Assistant => "assistant",
        };
        content.push(json!({"type":"text","text":format!("<turn role=\"{role}\">\n")}));
        for block in &message.blocks {
            match block {
                ContentBlock::Text(text) if !text.text.is_empty() => {
                    content.push(json!({"type":"text","text":text.text}));
                }
                ContentBlock::Image(image) => content.push(json!({
                    "type":"image",
                    "source":{"type":"base64","media_type":image.media_type,"data":image.data}
                })),
                _ => {}
            }
        }
        content.push(json!({"type":"text","text":"\n</turn>\n"}));
    }
    content.push(json!({"type":"text","text":"Reply to the last user turn as the assistant. Do not write a turn tag."}));
    Some(content)
}

fn cli_effort(effort: Effort) -> Option<String> {
    CLI_EFFORTS
        .contains(&effort)
        .then(|| effort.name().to_owned())
}

fn usage_of(usage: CliUsage) -> Usage {
    Usage {
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_5m_tokens: usage.cache_write_tokens,
        cache_write_1h_tokens: 0,
        reasoning_tokens: 0,
        cost_micros: None,
    }
}

fn stop_of(raw: Option<&str>) -> StopReason {
    match raw {
        Some("max_tokens") => StopReason::MaxTokens,
        Some("refusal") => StopReason::Refusal,
        _ => StopReason::EndTurn,
    }
}

fn failure(text: &str) -> ProviderError {
    let lowered = text.to_lowercase();
    if lowered.contains("not logged in") || lowered.contains("/login") {
        return ProviderError::Auth {
            message: "Claude Code is not signed in. Run claude auth login, then try again."
                .to_owned(),
        };
    }
    if lowered.contains("usage limit") || lowered.contains("rate limit") {
        return ProviderError::UsageLimit {
            message: text.to_owned(),
            reset_at: None,
        };
    }
    ProviderError::Reported {
        code: ErrorCode::ProviderProtocol,
        message: if text.is_empty() {
            "Claude Code ended the turn with an error.".to_owned()
        } else {
            text.to_owned()
        },
    }
}

struct State {
    events: mpsc::Receiver<CliEvent>,
    session: Arc<Session>,
    system_file: TempFile,
    requested: String,
    max_output_tokens: u32,
    effort: Effort,
    pending: VecDeque<Result<ProviderEvent, ProviderError>>,
    started: Vec<u32>,
    finished: bool,
    cancel: CancellationToken,
}

impl State {
    fn can_resume(&self, request: &ProviderRequest) -> bool {
        self.requested == request.model
            && self.max_output_tokens == request.max_output_tokens
            && self.effort == request.reasoning.effort
            && !self.events.is_closed()
            && !self.cancel.is_cancelled()
    }

    fn open(&mut self, index: u32, kind: BlockKind) {
        if !self.started.contains(&index) {
            self.started.push(index);
            self.pending
                .push_back(Ok(ProviderEvent::BlockStart { index, kind }));
        }
    }

    fn translate(&mut self, event: CliEventKind) {
        match event {
            CliEventKind::Started { session_id, model } => {
                update_live(|live| live.model = Some(model.clone()));
                self.pending.push_back(Ok(ProviderEvent::MessageStart {
                    id: session_id,
                    model,
                    usage: Usage::default(),
                }));
            }
            CliEventKind::TextDelta { index, text } => {
                self.open(index, BlockKind::Text);
                self.pending
                    .push_back(Ok(ProviderEvent::TextDelta { index, text }));
            }
            CliEventKind::ThinkingDelta { index, text } => {
                self.open(index, BlockKind::Reasoning);
                self.pending
                    .push_back(Ok(ProviderEvent::ReasoningSummaryDelta { index, text }));
            }
            CliEventKind::Text { index, text } => {
                self.open(index, BlockKind::Text);
                self.pending.push_back(Ok(ProviderEvent::BlockDone {
                    index,
                    block: ContentBlock::Text(TextBlock { text }),
                }));
            }
            CliEventKind::Finished {
                ok,
                text,
                stop_reason,
                usage,
                model,
                context_window,
                ..
            } => {
                self.finished = true;
                update_live(|live| {
                    if model.is_some() {
                        live.model = model;
                    }
                    if context_window.is_some() {
                        live.context_window = context_window;
                        live.requested = Some(self.requested.clone());
                    }
                });
                if ok {
                    let usage = usage_of(usage);
                    self.pending
                        .push_back(Ok(ProviderEvent::UsageUpdate { usage }));
                    self.pending.push_back(Ok(ProviderEvent::MessageStop {
                        stop_reason: stop_of(stop_reason.as_deref()),
                        raw_stop: stop_reason,
                        usage,
                    }));
                } else {
                    self.pending.push_back(Err(failure(&text)));
                }
            }
            CliEventKind::RateLimit {
                five_hour,
                seven_day,
            } => update_live(|live| {
                if five_hour.is_some() {
                    live.five_hour = five_hour;
                }
                if seven_day.is_some() {
                    live.seven_day = seven_day;
                }
            }),
            CliEventKind::Closed => {
                self.finished = true;
                self.pending.push_back(Err(ProviderError::TruncatedStream));
            }
            CliEventKind::Thinking { .. }
            | CliEventKind::ToolUse { .. }
            | CliEventKind::ToolResult { .. }
            | CliEventKind::Permission { .. } => {}
        }
    }

    async fn next(&mut self) -> Option<Result<ProviderEvent, ProviderError>> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(300);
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
                    return Some(Err(ProviderError::Cancelled));
                }
                () = tokio::time::sleep_until(deadline) => {
                    self.finished = true;
                    return Some(Err(ProviderError::Timeout { phase: TimeoutPhase::Idle }));
                }
                event = self.events.recv() => event,
            };
            let Some(event) = event else {
                self.finished = true;
                return Some(Err(ProviderError::TruncatedStream));
            };
            if event.parent.is_some() {
                continue;
            }
            if let CliEventKind::Permission { request_id, .. } = &event.kind {
                let answer = self.session.answer(
                    request_id,
                    PermissionAnswer::Deny {
                        message: "Tools are handled by the app, not by Claude Code.".to_owned(),
                    },
                );
                let result = tokio::select! {
                    () = self.cancel.cancelled() => Err(ProviderError::Cancelled),
                    result = tokio::time::timeout_at(deadline, answer) => match result {
                        Err(_) => Err(ProviderError::Timeout { phase: TimeoutPhase::Idle }),
                        Ok(result) => result.map_err(|error| ProviderError::Transport { message: error.to_string() }),
                    },
                };
                if let Err(error) = result {
                    self.finished = true;
                    return Some(Err(error));
                }
                continue;
            }
            self.translate(event.kind);
        }
    }
}

impl Provider for ClaudeCliProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Anthropic
    }

    fn capabilities(&self, model: &str) -> ProviderCapabilities {
        let seen = live();
        let window = seen
            .context_window
            .filter(|_| seen.requested.as_deref() == Some(model))
            .unwrap_or(CONTEXT_WINDOW);
        ProviderCapabilities {
            context_window: Some(window),
            max_output_tokens: MAX_OUTPUT_TOKENS,
            efforts: CLI_EFFORTS.to_vec(),
            reasoning_display: vec![ReasoningDisplay::Omitted],
            tools: false,
            parallel_tool_calls: false,
            vision_input: true,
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
            if cancel.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            let chain = request.cache.chain.filter(|_| request.cache.enabled);
            let previous = self
                .idle
                .take(chain)
                .filter(|state| state.can_resume(&request));
            let messages = if previous.is_some() {
                request
                    .messages
                    .last_chunk::<1>()
                    .map_or(&[][..], |m| m.as_slice())
            } else {
                &request.messages
            };
            let content = multimodal_transcript(messages);
            let prompt = content.is_none().then(|| plain_transcript(messages));
            if prompt.as_ref().is_some_and(String::is_empty) {
                return Err(ProviderError::InvalidRequest {
                    reason: "there is no message to send".to_owned(),
                });
            }
            let (session, events, system_file) = if let Some(state) = previous {
                (state.session, state.events, state.system_file)
            } else {
                let system_file = TempFile::system_prompt(&request)?;
                let config = SessionConfig {
                    program: self.program.clone(),
                    cwd: std::env::temp_dir(),
                    model: Some(request.model.clone()),
                    effort: cli_effort(request.reasoning.effort),
                    max_output_tokens: request.max_output_tokens,
                    permission_mode: None,
                    resume: None,
                    mcp_config: None,
                    setting_sources: Some(String::new()),
                    tools: Some(String::new()),
                    system_prompt_file: Some(system_file.path().to_path_buf()),
                    persist: false,
                };
                let (session, events) =
                    Session::start(&config).map_err(|error| ProviderError::Transport {
                        message: error.to_string(),
                    })?;
                (session, events, system_file)
            };
            let send = async {
                if let Some(blocks) = content {
                    session.send_user_blocks(blocks).await
                } else {
                    session
                        .send_user(prompt.as_deref().unwrap_or_default())
                        .await
                }
            };
            let delivery = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(ProviderError::Cancelled),
                result = tokio::time::timeout(std::time::Duration::from_secs(30), send) =>
                    result.map_err(|_| ProviderError::Timeout { phase: TimeoutPhase::FirstEvent })?,
            };
            delivery.map_err(|error| ProviderError::Transport {
                message: error.to_string(),
            })?;
            let state = State {
                events,
                session,
                system_file,
                requested: request.model.clone(),
                max_output_tokens: request.max_output_tokens,
                effort: request.reasoning.effort,
                pending: VecDeque::new(),
                started: Vec::new(),
                finished: false,
                cancel,
            };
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
            Ok(events.boxed())
        })
    }
}

#[cfg(test)]
mod tests {
    use bh_types::{ContentBlock, Message, Role, TextBlock};

    use super::{cli_effort, failure, stop_of};
    use bh_provider::ProviderError;
    use bh_types::{Effort, StopReason};

    fn message(role: Role, text: &str) -> Message {
        Message {
            role,
            blocks: vec![ContentBlock::Text(TextBlock {
                text: text.to_owned(),
            })],
            origin: None,
        }
    }

    #[test]
    fn images_stay_in_their_original_turns() {
        let mut first = message(Role::User, "First");
        first.blocks.push(ContentBlock::Image(bh_types::ImageBlock {
            media_type: "image/png".into(),
            data: "YQ==".into(),
        }));
        let blocks = super::multimodal_transcript(&[
            first,
            message(Role::Assistant, "Answer"),
            message(Role::User, "Next"),
        ])
        .unwrap();
        assert_eq!(blocks[2]["type"], "image");
        assert_eq!(blocks[5]["text"], "Answer");
        assert_eq!(blocks[8]["text"], "Next");
    }

    #[tokio::test]
    async fn a_cancelled_request_does_not_start_claude() {
        use bh_provider::{Provider, ProviderRequest};
        let provider = super::ClaudeCliProvider::new(std::path::PathBuf::new());
        let cancel = super::CancellationToken::new();
        cancel.cancel();
        let request = ProviderRequest {
            model: "sonnet".into(),
            messages: vec![message(Role::User, "Hello")],
            system: bh_types::SystemPrompt::default(),
            tools: vec![],
            max_output_tokens: 512,
            reasoning: bh_provider::ReasoningConfig {
                effort: Effort::Low,
                display: super::ReasoningDisplay::Omitted,
            },
            cache: bh_provider::CachePlan::default(),
        };
        assert!(matches!(
            provider.stream(request, cancel).await,
            Err(super::ProviderError::Cancelled)
        ));
    }

    #[tokio::test]
    #[ignore = "needs Claude Code installed and signed in"]
    async fn the_installed_command_streams_a_reply_through_the_provider() {
        use bh_provider::{
            CachePlan, Provider, ProviderEvent, ProviderRequest, ReasoningConfig, ReasoningDisplay,
        };
        use bh_types::{Stability, SystemPrompt, SystemSegment};
        use futures_util::StreamExt;
        use tokio_util::sync::CancellationToken;

        let provider = super::ClaudeCliProvider::new(crate::locate().expect("claude is installed"));
        let request = ProviderRequest {
            model: "sonnet".to_owned(),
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
        };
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
    fn only_the_levels_the_command_knows_are_passed() {
        assert_eq!(cli_effort(Effort::Xhigh).as_deref(), Some("xhigh"));
        assert_eq!(cli_effort(Effort::None), None);
        assert_eq!(cli_effort(Effort::Minimal), None);
    }

    #[test]
    fn a_failed_turn_maps_to_the_right_error() {
        assert!(matches!(
            failure("Not logged in · Please run /login"),
            ProviderError::Auth { .. }
        ));
        assert!(matches!(
            failure("You hit your usage limit"),
            ProviderError::UsageLimit { .. }
        ));
        assert!(matches!(failure(""), ProviderError::Reported { .. }));
        assert_eq!(stop_of(Some("max_tokens")), StopReason::MaxTokens);
        assert_eq!(stop_of(None), StopReason::EndTurn);
    }
}
