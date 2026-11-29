#![allow(clippy::needless_pass_by_value)]

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use bh_auth::{CredentialStore, Pending, ProviderId, Refresher};
use bh_config::Settings;
use bh_provider::{ProviderRequest, ReasoningConfig, ReasoningDisplay};
use bh_types::{
    Effort, ModelRef, Stability, SystemPrompt, SystemSegment,
    ipc::{Attachment, ErrorEnvelope, StreamFrame, ToolDecision},
};
use tauri::{Manager, Window, ipc::Channel};

use crate::{
    agent::{self, Agent, AgentStore, PermissionMode, Renew},
    approvals::Approvals,
    attachments,
    catalog::Catalog,
    errors,
    guard::{Conversations, TurnGuard},
    providers, session, sessions,
};

pub const PROMPT_MAX_CHARS: usize = 200_000;

const TOOL_GUIDANCE: &str = "You can list, read, create and edit files in the project folder, run commands there, use the git and GitHub CLI tools to inspect and record work, and run project_check to see the project's fmt, lint, test, unused dependency and outdated dependency results before you call the work done. Every path is relative to the project root. Read a file before you edit or overwrite it. Prefer small, exact edits. A write whose brackets do not balance or whose JSON does not parse is refused; fix it and try again. After a change, say what changed.";

pub struct AppState {
    settings: Mutex<Settings>,
    store: CredentialStore,
    refresher: Refresher,
    catalog: Catalog,
    conversations: Conversations,
    approvals: Approvals,
    pending: tokio::sync::Mutex<Option<(ProviderId, Pending)>>,
    sessions: Mutex<HashMap<String, String>>,
    history: Option<Arc<bh_store::Store>>,
}

impl AppState {
    pub fn from_environment() -> Self {
        Self {
            settings: Mutex::new(bh_config::load()),
            store: CredentialStore::new(),
            refresher: Refresher::new(),
            catalog: Catalog::from_environment(),
            conversations: Conversations::default(),
            approvals: Approvals::default(),
            pending: tokio::sync::Mutex::new(None),
            sessions: Mutex::new(HashMap::new()),
            history: open_store(),
        }
    }

    pub fn history(&self) -> Option<&Arc<bh_store::Store>> {
        self.history.as_ref()
    }

    pub fn approvals(&self) -> &Approvals {
        &self.approvals
    }

    pub fn new_session(&self, label: &str) -> String {
        let id = next_session_id(self.history.as_deref());
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(label.to_owned(), id.clone());
        id
    }

    pub fn reset_window(&self, label: &str) {
        let session = self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(label);
        if let Some(session) = session {
            if self.conversations.reset(&session) {
                tracing::info!(%session, "conversation reset");
            }
            self.approvals.forget(&session);
        }
    }

    pub fn seed_session(&self, id: &str, stored: &[bh_store::StoredMessage]) {
        self.conversations.seed(id, session::messages_from(stored));
    }

    pub fn settings(&self) -> Settings {
        self.settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn replace_settings(&self, settings: Settings) -> Result<(), ErrorEnvelope> {
        let settings = settings.sanitized();
        bh_config::save(&settings).map_err(|message| ErrorEnvelope {
            code: bh_types::ErrorCode::Internal,
            message,
            retryable: false,
            user_action: None,
            request_id: None,
            correlation_id: "settings".to_owned(),
        })?;
        *self.settings.lock().unwrap_or_else(PoisonError::into_inner) = settings;
        Ok(())
    }

    pub fn store(&self) -> &CredentialStore {
        &self.store
    }

    pub fn refresher(&self) -> &Refresher {
        &self.refresher
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    pub fn pending(&self) -> &tokio::sync::Mutex<Option<(ProviderId, Pending)>> {
        &self.pending
    }
}

fn next_session_id(store: Option<&bh_store::Store>) -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    store.map_or_else(
        || {
            COUNTER
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                .to_string()
        },
        bh_store::Store::new_session_id,
    )
}

fn open_store() -> Option<Arc<bh_store::Store>> {
    let base = std::env::var_os("APPDATA")
        .map_or_else(|| std::path::PathBuf::from("."), std::path::PathBuf::from);
    let path = base.join("BarryHarness").join("sessions.db");
    match bh_store::Store::open(&path) {
        Ok(store) => Some(Arc::new(store)),
        Err(error) => {
            tracing::warn!(%error, "sessions will not be saved");
            None
        }
    }
}

pub fn parse_effort(value: &str) -> Effort {
    match value {
        "minimal" => Effort::Minimal,
        "low" => Effort::Low,
        "medium" => Effort::Medium,
        "high" => Effort::High,
        "xhigh" => Effort::Xhigh,
        "max" => Effort::Max,
        _ => Effort::None,
    }
}

pub fn system_prompt(settings: &Settings) -> SystemPrompt {
    if settings.system_prompt.trim().is_empty() {
        return SystemPrompt::default();
    }
    SystemPrompt {
        segments: vec![SystemSegment {
            text: settings.system_prompt.clone(),
            stability: Stability::Static,
        }],
    }
}

fn turn_system(settings: &Settings, project: Option<&Path>, tools: bool) -> SystemPrompt {
    let mut segments = system_prompt(settings).segments;
    if tools {
        segments.push(SystemSegment {
            text: TOOL_GUIDANCE.to_owned(),
            stability: Stability::Static,
        });
        if let Some(root) = project {
            segments.push(SystemSegment {
                text: format!(
                    "The project folder is {}. Every path you pass to a tool is relative to it.",
                    root.display()
                ),
                stability: Stability::Project,
            });
        }
    }
    SystemPrompt { segments }
}

fn project_root(state: &AppState, session: &str) -> Option<PathBuf> {
    let store = state.history()?;
    sessions::turn_project(store, &state.settings(), session)
}

#[tauri::command]
pub async fn send_prompt(
    window: Window,
    state: tauri::State<'_, AppState>,
    session: String,
    prompt: String,
    attachments: Vec<Attachment>,
    on_frame: Channel<StreamFrame>,
) -> Result<(), ErrorEnvelope> {
    let prompt = validate_prompt(prompt)?;
    let user_text = prompt.clone();
    let settings = state.settings();
    let resolved = providers::resolve(state.inner(), &settings, &session).await?;
    let provider = resolved.provider;
    let capabilities = provider.capabilities(&settings.model);
    let permission = PermissionMode::parse(&settings.permission_mode);
    let shell = bh_tools::Shell::parse(&settings.shell);
    let project = project_root(&state, &session);
    let tools = if permission == PermissionMode::Deny || !capabilities.tools {
        Vec::new()
    } else {
        agent::tools_for(true)
    };
    let system = turn_system(&settings, project.as_deref(), !tools.is_empty());
    tracing::info!(
        session = %session,
        project = ?project,
        tools = tools.len(),
        "turn started"
    );
    let ticket = state
        .conversations
        .lock()
        .entry(session.clone())
        .or_default()
        .begin(
            prompt,
            ModelRef {
                provider: provider.kind(),
                model: settings.model.clone(),
            },
        )
        .map_err(|_| {
            errors::invalid_request(
                "A response is already being generated. Stop it or wait for it to finish.",
                "busy",
            )
        })?;
    let guard = TurnGuard::new(
        state.conversations.clone(),
        session.clone(),
        ticket.turn,
        on_frame,
    );
    let max_output_tokens = state
        .catalog()
        .output_limit(&settings.provider, &settings.model)
        .unwrap_or(capabilities.max_output_tokens);
    let attachment_blocks = attachments::resolve(
        attachments,
        capabilities.vision_input && provider.kind() == bh_types::ProviderKind::Anthropic,
    )?;
    let mut history = ticket.history;
    if !attachment_blocks.is_empty()
        && let Some(user) = history.last_mut()
    {
        user.blocks.extend(attachment_blocks);
    }
    let cache = bh_anthropic::plan_cache(&tools, &system, &history, &capabilities.cache);
    let request = ProviderRequest {
        model: settings.model,
        system,
        messages: history,
        tools,
        max_output_tokens,
        reasoning: ReasoningConfig {
            effort: parse_effort(&settings.effort),
            display: ReasoningDisplay::Summarized,
        },
        cache,
    };
    let store = state.history().map(|store| AgentStore {
        store: Arc::clone(store),
        session: session.clone(),
        title: user_text.chars().take(60).collect(),
    });
    if let Some(store) = &store {
        store.record_user(&user_text);
    }
    let app = window.app_handle().clone();
    let renew_app = app.clone();
    let signed_in = resolved.signed_in;
    let renew: Renew = Box::new(move || {
        let signed_in = signed_in.clone();
        let app = renew_app.clone();
        Box::pin(async move {
            let (id, rejected) = signed_in?;
            let state = app.state::<AppState>();
            providers::renewed(state.inner(), id, &rejected)
                .await
                .inspect_err(|error| {
                    tracing::warn!(
                        code = error.code.as_str(),
                        "the sign-in could not be renewed"
                    );
                })
                .ok()
        })
    });
    tauri::async_runtime::spawn(async move {
        let managed = app.state::<AppState>();
        let agent = Agent {
            session: &session,
            project: project.as_deref(),
            permission,
            shell,
            approvals: managed.approvals(),
            cancel: ticket.cancel,
            correlation: guard.correlation_id(),
            store: store.as_ref(),
        };
        let run = agent::run(provider.as_ref(), request, &agent, guard.sink(), &renew).await;
        drop(agent);
        guard.settle(run);
    });
    Ok(())
}

#[tauri::command]
pub fn tool_decide(
    state: tauri::State<'_, AppState>,
    session: String,
    call_id: String,
    decision: ToolDecision,
) -> Result<(), ErrorEnvelope> {
    state.approvals().decide(&session, &call_id, decision)
}

#[tauri::command]
pub fn new_chat(window: Window, state: tauri::State<'_, AppState>) {
    state.reset_window(window.label());
    state.new_session(window.label());
}

#[tauri::command]
pub fn cancel_turn(
    state: tauri::State<'_, AppState>,
    session: String,
) -> Result<(), ErrorEnvelope> {
    if let Some(conversation) = state.conversations.lock().get(&session) {
        conversation.cancel();
    }
    state.approvals().forget(&session);
    Ok(())
}

fn validate_prompt(prompt: String) -> Result<String, ErrorEnvelope> {
    if prompt.trim().is_empty() {
        return Err(errors::invalid_request(
            "Type a message to send.",
            "validation",
        ));
    }
    if prompt.chars().count() > PROMPT_MAX_CHARS {
        return Err(errors::invalid_request(
            "The message is longer than 200,000 characters. Shorten it, then send again.",
            "validation",
        ));
    }
    Ok(prompt)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use bh_config::Settings;

    use super::{TOOL_GUIDANCE, turn_system};

    #[test]
    fn the_system_prompt_names_the_project_when_tools_are_on() {
        let prompt = turn_system(&Settings::default(), Some(Path::new("D:/work/app")), true);
        assert!(
            prompt
                .segments
                .iter()
                .any(|segment| segment.text.contains("D:/work/app"))
        );
        assert!(
            prompt
                .segments
                .iter()
                .any(|segment| segment.text == TOOL_GUIDANCE)
        );
    }

    #[test]
    fn a_turn_without_tools_carries_no_project_segment() {
        let prompt = turn_system(&Settings::default(), Some(Path::new("D:/work/app")), false);
        assert!(prompt.segments.is_empty());
    }
}
