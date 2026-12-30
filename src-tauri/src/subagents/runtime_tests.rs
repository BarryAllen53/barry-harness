use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use bh_config::{RoleModel, Settings};
use bh_provider::{
    CacheCapabilities, CacheMode, Provider, ProviderCapabilities, ProviderError, ProviderEvent,
    ProviderRequest, ProviderStream,
};
use bh_router::AgentRole;
use bh_types::{
    ContentBlock, JsonText, McpServerSpec, McpTransport, McpVar, ProviderKind, StopReason,
    TextBlock, ToolCallId, ToolUseBlock, Usage, ipc::UiEvent,
};
use futures_util::{StreamExt, future::BoxFuture};
use tokio_util::sync::CancellationToken;

use super::{ResolvedChild, RoleResolver, Runtime, runtime::role_notes};
use crate::{
    agent::{Agent, CallOutcome, PermissionMode},
    approvals::Approvals,
    run_context::RunContext,
    tasks::Registry,
};

#[derive(Clone)]
pub(super) enum Mode {
    Answer,
    Pending(Arc<tokio::sync::Notify>),
    Panic,
    Fail,
    Call {
        name: &'static str,
        arguments: &'static str,
    },
    MaxTokens {
        text: &'static str,
        always: bool,
    },
}

pub(super) struct Answering {
    pub(super) seen: Arc<Mutex<Vec<ProviderRequest>>>,
    pub(super) mode: Mode,
}

impl Provider for Answering {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Anthropic
    }
    fn capabilities(&self, _model: &str) -> ProviderCapabilities {
        ProviderCapabilities {
            context_window: Some(200_000),
            max_output_tokens: 16_000,
            efforts: Vec::new(),
            reasoning_display: Vec::new(),
            tools: true,
            parallel_tool_calls: false,
            vision_input: false,
            cache: CacheCapabilities {
                mode: CacheMode::ExplicitBreakpoints,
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
        _cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
        let iteration = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(request);
            seen.len() - 1
        };
        match &self.mode {
            Mode::Pending(ready) => {
                ready.notify_one();
                return Box::pin(async { Ok(futures_util::stream::pending().boxed()) });
            }
            Mode::Panic => panic!("a child provider panicked"),
            Mode::Fail => {
                return Box::pin(async {
                    Err(ProviderError::Transport {
                        message: "the role provider refused the connection".to_owned(),
                    })
                });
            }
            Mode::Call { name, arguments } if iteration == 0 => {
                let call = ToolUseBlock {
                    call_id: ToolCallId::new("child-call"),
                    name: (*name).to_owned(),
                    arguments: JsonText::new((*arguments).to_owned()).unwrap(),
                    provider_item_id: None,
                };
                return Box::pin(async move {
                    Ok(futures_util::stream::iter(vec![
                        Ok(ProviderEvent::BlockDone {
                            index: 0,
                            block: ContentBlock::ToolUse(call),
                        }),
                        Ok(ProviderEvent::MessageStop {
                            stop_reason: StopReason::ToolUse,
                            raw_stop: None,
                            usage: Usage::default(),
                        }),
                    ])
                    .boxed())
                });
            }
            Mode::MaxTokens { text, always } if *always || iteration == 0 => {
                let mut events = Vec::new();
                if !text.is_empty() {
                    events.push(Ok(ProviderEvent::BlockDone {
                        index: 0,
                        block: ContentBlock::Text(TextBlock {
                            text: (*text).to_owned(),
                        }),
                    }));
                }
                events.push(Ok(ProviderEvent::MessageStop {
                    stop_reason: StopReason::MaxTokens,
                    raw_stop: None,
                    usage: Usage::default(),
                }));
                return Box::pin(async move { Ok(futures_util::stream::iter(events).boxed()) });
            }
            Mode::Answer | Mode::Call { .. } | Mode::MaxTokens { .. } => {}
        }
        Box::pin(async {
            Ok(futures_util::stream::iter(vec![
                Ok(ProviderEvent::BlockDone {
                    index: 0,
                    block: ContentBlock::Text(TextBlock {
                        text: "child report".to_owned(),
                    }),
                }),
                Ok(ProviderEvent::MessageStop {
                    stop_reason: StopReason::EndTurn,
                    raw_stop: None,
                    usage: Usage::default(),
                }),
            ])
            .boxed())
        })
    }
}

pub(super) fn call(role: &str) -> ToolUseBlock {
    ToolUseBlock {
        call_id: ToolCallId::new(format!("delegate-{role}")),
        name: "delegate".to_owned(),
        arguments: JsonText::new(
            serde_json::json!({"role":role,"task":"Inspect the task without changing files."})
                .to_string(),
        )
        .unwrap(),
        provider_item_id: None,
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn role_models_run_real_fresh_loops_without_parent_history_or_prompt() {
    let root = std::env::temp_dir().join(format!("bh-child-models-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let resolved = Arc::new(Mutex::new(Vec::new()));
    let resolve: RoleResolver = {
        let seen = Arc::clone(&seen);
        let resolved = Arc::clone(&resolved);
        Arc::new(move |settings, _session| {
            resolved
                .lock()
                .unwrap()
                .push((settings.provider.clone(), settings.model.clone()));
            let provider = Arc::new(Answering {
                seen: Arc::clone(&seen),
                mode: Mode::Answer,
            });
            Box::pin(async move {
                Ok(ResolvedChild {
                    price: None,
                    provider,
                    renew: Box::new(|| Box::pin(async { None })),
                    output_limit: 16_000,
                    context_limit: Some(200_000),
                    efforts: Vec::new(),
                })
            })
        })
    };
    let mut settings = Settings {
        system_prompt: "PARENT_ONLY_PRIVATE_CONTEXT".to_owned(),
        ..Settings::default()
    };
    settings.trio.agents.models.insert(
        "researcher".to_owned(),
        RoleModel {
            provider: "openai".to_owned(),
            model: "research-model".to_owned(),
        },
    );
    settings.trio.agents.models.insert(
        "reviewer".to_owned(),
        RoleModel {
            provider: "gemini".to_owned(),
            model: "review-model".to_owned(),
        },
    );
    let runtime = Arc::new(Runtime {
        settings,
        resolve,
        learning: None,
        children: std::sync::Mutex::new(std::collections::HashMap::new()),
    });
    let mut context = RunContext::root("root-run".to_owned());
    context.delegates = Some(runtime);
    let approvals = Approvals::default();
    let tasks = Arc::new(Registry::default());
    let agent = Agent {
        session: "session-models",
        project: Some(&root),
        permission: PermissionMode::Allow,
        shell: bh_tools::Shell::Auto,
        review: None,
        approvals: &approvals,
        cancel: CancellationToken::new(),
        correlation: "test",
        store: None,
        tasks: Some(Arc::clone(&tasks)),
        todos: None,
        extensions: None,
        text_tools: false,
        run: Some(&context),
    };
    let sink = super::tests::Recording::default();
    for role in ["researcher", "reviewer"] {
        let result = super::execute(&agent, 0, &call(role), &sink).await;
        assert!(
            matches!(result, CallOutcome::Result(ContentBlock::ToolResult(result)) if !result.is_error)
        );
    }
    assert_eq!(
        *resolved.lock().unwrap(),
        vec![
            ("openai".to_owned(), "research-model".to_owned()),
            ("gemini".to_owned(), "review-model".to_owned())
        ]
    );
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let permitted: Vec<_> = crate::agent::tools_for(true)
        .into_iter()
        .filter(|tool| bh_router::AgentRole::Reviewer.permits_tool(&tool.name))
        .collect();
    let expected = crate::agent::families::project(&permitted);
    for request in requests.iter() {
        assert_eq!(request.messages.len(), 1);
        assert!(
            matches!(&request.messages[0].blocks[0], ContentBlock::Text(text) if text.text == "Inspect the task without changing files.")
        );
        assert!(
            !request
                .system
                .segments
                .iter()
                .any(|segment| segment.text.contains("PARENT_ONLY_PRIVATE_CONTEXT"))
        );
        assert!(request.tools.iter().all(|tool| {
            expected.iter().any(|allowed| {
                allowed.name == tool.name && allowed.input_schema.get() == tool.input_schema.get()
            })
        }));
        assert_eq!(request.max_output_tokens, 16_000);
    }
    assert_eq!(tasks.list("session-models").len(), 2);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines, clippy::await_holding_lock)]
async fn a_custom_agent_name_runs_with_its_tools_model_and_instructions() {
    let root = std::env::temp_dir().join(format!("bh-child-custom-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let folder = root.join(".barry").join("agents");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("triage.md"),
        "---\nname: triage\ndescription: Sorts incoming reports\ntools: read_file, grep\nmodel: local/small-model\nrole: researcher\n---\nOnly inspect logs and never edit files.\n",
    )
    .unwrap();
    std::fs::write(
        root.join(".barry/hooks.json"),
        r#"{"hooks":{
            "SubagentStart":[{"matcher":"triage","hooks":[{"command":"echo HOOKED_TASK"}]}],
            "SubagentStop":[{"matcher":"triage","hooks":[{"command":"echo '{\"additionalContext\":\"HOOKED_REPORT\"}'"}]}]
        }}"#,
    )
    .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let resolved = Arc::new(Mutex::new(Vec::new()));
    let resolve: RoleResolver = {
        let seen = Arc::clone(&seen);
        let resolved = Arc::clone(&resolved);
        Arc::new(move |settings, _session| {
            resolved
                .lock()
                .unwrap()
                .push((settings.provider.clone(), settings.model.clone()));
            let provider = Arc::new(Answering {
                seen: Arc::clone(&seen),
                mode: Mode::Answer,
            });
            Box::pin(async move {
                Ok(ResolvedChild {
                    price: None,
                    provider,
                    renew: Box::new(|| Box::pin(async { None })),
                    output_limit: 16_000,
                    context_limit: Some(200_000),
                    efforts: Vec::new(),
                })
            })
        })
    };
    let runtime = Arc::new(Runtime {
        settings: Settings::default(),
        resolve,
        learning: None,
        children: std::sync::Mutex::new(std::collections::HashMap::new()),
    });
    let mut context = RunContext::root("root-run".to_owned());
    context.delegates = Some(runtime);
    let approvals = Approvals::default();
    let tasks = Arc::new(Registry::default());
    let agent = Agent {
        session: "session-custom",
        project: Some(&root),
        permission: PermissionMode::Allow,
        shell: bh_tools::Shell::Auto,
        review: None,
        approvals: &approvals,
        cancel: CancellationToken::new(),
        correlation: "test",
        store: None,
        tasks: Some(Arc::clone(&tasks)),
        todos: None,
        extensions: None,
        text_tools: false,
        run: Some(&context),
    };
    let sink = super::tests::Recording::default();
    let result = super::execute(&agent, 0, &call("triage"), &sink).await;
    assert!(
        matches!(&result, CallOutcome::Result(ContentBlock::ToolResult(result)) if !result.is_error),
        "the custom agent did not run"
    );
    let CallOutcome::Result(result) = result else {
        return;
    };
    assert!(
        serde_json::to_string(&result)
            .unwrap()
            .contains("HOOKED_REPORT"),
        "the closing hook did not add its note"
    );
    assert_eq!(
        *resolved.lock().unwrap(),
        vec![("local".to_owned(), "small-model".to_owned())]
    );
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        serde_json::to_string(&requests[0].messages)
            .unwrap()
            .contains("HOOKED_TASK"),
        "the opening hook did not reach the child task"
    );
    let names: Vec<&str> = requests[0]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(names, vec!["grep", "read_file"]);
    assert!(
        requests[0].system.segments.iter().any(|segment| segment
            .text
            .contains("Only inspect logs and never edit files.")),
        "the custom instructions are missing from the child system prompt"
    );
    assert!(
        requests[0]
            .system
            .segments
            .iter()
            .any(|segment| segment.text.contains("triage")),
        "the custom agent name is missing from the child system prompt"
    );

    drop(requests);
    let unknown = super::execute(&agent, 0, &call("nobody"), &sink).await;
    assert!(
        matches!(unknown, CallOutcome::Result(ContentBlock::ToolResult(result)) if result.is_error),
        "an unknown role name must fail"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_started_event_with_the_bounded_task_precedes_the_first_child_frame() {
    let root = std::env::temp_dir().join(format!("bh-child-started-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let resolve: RoleResolver = Arc::new(move |_settings, _session| {
        let provider = Arc::new(Answering {
            seen: Arc::new(Mutex::new(Vec::new())),
            mode: Mode::Answer,
        });
        Box::pin(async move {
            Ok(ResolvedChild {
                price: None,
                provider,
                renew: Box::new(|| Box::pin(async { None })),
                output_limit: 16_000,
                context_limit: Some(200_000),
                efforts: Vec::new(),
            })
        })
    });
    let runtime = Arc::new(Runtime {
        settings: Settings::default(),
        resolve,
        learning: None,
        children: std::sync::Mutex::new(std::collections::HashMap::new()),
    });
    let mut context = RunContext::root("root-run".to_owned());
    context.delegates = Some(Arc::clone(&runtime));
    let approvals = Approvals::default();
    let agent = Agent {
        session: "session-started",
        project: Some(&root),
        permission: PermissionMode::Allow,
        shell: bh_tools::Shell::Auto,
        review: None,
        approvals: &approvals,
        cancel: CancellationToken::new(),
        correlation: "test",
        store: None,
        tasks: Some(Arc::new(Registry::default())),
        todos: None,
        extensions: None,
        text_tools: false,
        run: Some(&context),
    };
    let task = "é".repeat(400);
    let delegate = ToolUseBlock {
        call_id: ToolCallId::new("delegate-started"),
        name: "delegate".to_owned(),
        arguments: JsonText::new(serde_json::json!({"role":"researcher","task":task}).to_string())
            .unwrap(),
        provider_item_id: None,
    };
    let sink = super::tests::Recording::default();
    let result = super::execute(&agent, 0, &delegate, &sink).await;
    assert!(matches!(result, CallOutcome::Result(_)));
    let events = sink.events();
    let started = events
        .iter()
        .position(|event| matches!(event, UiEvent::SubagentStarted { .. }))
        .expect("a started event");
    let first_child = events
        .iter()
        .position(|event| matches!(event, UiEvent::Subagent { .. }))
        .expect("a child frame");
    assert!(started < first_child);
    let UiEvent::SubagentStarted {
        run_id,
        parent_call_id,
        role,
        provider,
        model,
        task: shown,
    } = &events[started]
    else {
        unreachable!();
    };
    assert!(
        matches!(&events[first_child], UiEvent::Subagent { run_id: child, .. } if child == run_id)
    );
    assert_eq!(parent_call_id, "delegate-started");
    assert_eq!(role, "researcher");
    assert_eq!(provider, &Settings::default().provider);
    assert_eq!(model, &Settings::default().model);
    assert_eq!(shown.chars().count(), 300);
    assert!(task.starts_with(shown.as_str()));
    std::fs::remove_dir_all(root).unwrap();
}

struct SkillProject {
    root: PathBuf,
    extensions: bh_ext::Extensions,
}

impl SkillProject {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("bh-role-notes-{}-{name}", std::process::id()));
        let skill = root.join("project").join("skills").join("demo");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: demo\ndescription: role notes\n---\nbody\n",
        )
        .unwrap();
        let extensions = bh_ext::Extensions::new(root.join("config"));
        Self { root, extensions }
    }

    fn project(&self) -> PathBuf {
        self.root.join("project")
    }

    fn agents(&self) -> PathBuf {
        self.project().join("skills").join("demo").join("agents")
    }

    fn notes(&self) -> Result<Option<String>, String> {
        role_notes(&self.extensions, &self.project(), AgentRole::Reviewer)
    }
}

impl Drop for SkillProject {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

#[cfg(unix)]
fn link(target: &Path, alias: &Path) {
    std::os::unix::fs::symlink(target, alias).unwrap();
}

#[cfg(windows)]
fn link(target: &Path, alias: &Path) {
    let status = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(alias)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn a_missing_role_definition_adds_no_notes() {
    let skill = SkillProject::new("missing");
    assert_eq!(skill.notes(), Ok(None));
    std::fs::create_dir_all(skill.agents()).unwrap();
    std::fs::write(skill.agents().join("tester.md"), "tester notes").unwrap();
    assert_eq!(skill.notes(), Ok(None));
}

#[test]
fn a_role_definition_up_to_sixteen_kib_is_read_and_a_longer_one_is_refused() {
    let skill = SkillProject::new("size");
    std::fs::create_dir_all(skill.agents()).unwrap();
    let path = skill.agents().join("reviewer.md");
    std::fs::write(&path, "r".repeat(16 * 1024)).unwrap();
    assert_eq!(skill.notes(), Ok(Some("r".repeat(16 * 1024))));
    std::fs::write(&path, "r".repeat(16 * 1024 + 1)).unwrap();
    let refusal = skill.notes().unwrap_err();
    assert!(refusal.contains("16 KiB"), "{refusal}");
}

#[test]
fn an_agents_link_that_escapes_the_skill_directory_is_refused() {
    let skill = SkillProject::new("escape");
    let outside = skill.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("reviewer.md"), "OUTSIDE_NOTES").unwrap();
    link(&outside, &skill.agents());
    let refusal = skill.notes().unwrap_err();
    assert!(refusal.contains("escapes its skill directory"), "{refusal}");
}

#[tokio::test]
async fn disabled_delegation_never_resolves_a_provider_even_when_called_directly() {
    let mut settings = Settings::default();
    settings.trio.agents.enabled = false;
    let runtime = Arc::new(Runtime {
        settings,
        resolve: Arc::new(|_, _| panic!("disabled delegation resolved a provider")),
        learning: None,
        children: std::sync::Mutex::new(std::collections::HashMap::new()),
    });
    let mut context = RunContext::root("root-run".to_owned());
    context.delegates = Some(runtime);
    let approvals = Approvals::default();
    let agent = Agent {
        session: "disabled",
        project: None,
        permission: PermissionMode::Allow,
        shell: bh_tools::Shell::Auto,
        review: None,
        approvals: &approvals,
        cancel: CancellationToken::new(),
        correlation: "test",
        store: None,
        tasks: None,
        todos: None,
        extensions: None,
        text_tools: false,
        run: Some(&context),
    };
    let result = super::execute(
        &agent,
        0,
        &call("reviewer"),
        &super::tests::Recording::default(),
    )
    .await;
    assert!(
        matches!(result, CallOutcome::Result(ContentBlock::ToolResult(result)) if result.is_error)
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn a_child_request_carries_no_parent_history_credentials_or_settings_secrets() {
    let root = std::env::temp_dir().join(format!("bh-child-secrets-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let resolve: RoleResolver = {
        let seen = Arc::clone(&seen);
        Arc::new(move |_, _| {
            let provider = Arc::new(Answering {
                seen: Arc::clone(&seen),
                mode: Mode::Answer,
            });
            Box::pin(async move {
                Ok(ResolvedChild {
                    price: None,
                    provider,
                    renew: Box::new(|| Box::pin(async { None })),
                    output_limit: 16_000,
                    context_limit: Some(200_000),
                    efforts: Vec::new(),
                })
            })
        })
    };
    let mut settings = Settings {
        system_prompt: "PARENT_PROMPT_MARKER".to_owned(),
        ..Settings::default()
    };
    settings.extra.insert(
        "apiKey".to_owned(),
        serde_json::json!("SETTINGS_API_KEY_MARKER"),
    );
    settings.mcp_servers.push(McpServerSpec {
        id: "vault".to_owned(),
        name: "Vault".to_owned(),
        transport: McpTransport::Http,
        command: String::new(),
        args: Vec::new(),
        env: vec![McpVar {
            name: "VAULT_TOKEN".to_owned(),
            value: "MCP_ENV_TOKEN_MARKER".to_owned(),
        }],
        url: "https://vault.example.test/mcp".to_owned(),
        headers: vec![McpVar {
            name: "Authorization".to_owned(),
            value: "Bearer MCP_HEADER_TOKEN_MARKER".to_owned(),
        }],
        enabled: true,
        timeout_ms: 30_000,
        oauth: false,
    });
    let runtime = Arc::new(Runtime {
        settings,
        resolve,
        learning: None,
        children: std::sync::Mutex::new(std::collections::HashMap::new()),
    });
    let mut context = RunContext::root("root-run".to_owned());
    context.delegates = Some(runtime);
    let approvals = Approvals::default();
    let tasks = Arc::new(Registry::default());
    let agent = Agent {
        session: "PARENT_SESSION_HISTORY_MARKER",
        project: Some(&root),
        permission: PermissionMode::Allow,
        shell: bh_tools::Shell::Auto,
        review: None,
        approvals: &approvals,
        cancel: CancellationToken::new(),
        correlation: "test",
        store: None,
        tasks: Some(tasks),
        todos: None,
        extensions: None,
        text_tools: false,
        run: Some(&context),
    };
    let result = super::execute(
        &agent,
        0,
        &call("reviewer"),
        &super::tests::Recording::default(),
    )
    .await;
    assert!(
        matches!(result, CallOutcome::Result(ContentBlock::ToolResult(result)) if !result.is_error)
    );
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.messages.len(), 1);
    assert_eq!(request.system.segments.len(), 2);
    let rendered = format!("{request:?}");
    assert!(!rendered.contains("Graphify"));
    assert!(rendered.contains("Inspect the task without changing files."));
    for marker in [
        "PARENT_PROMPT_MARKER",
        "PARENT_SESSION_HISTORY_MARKER",
        "SETTINGS_API_KEY_MARKER",
        "MCP_ENV_TOKEN_MARKER",
        "MCP_HEADER_TOKEN_MARKER",
        "vault.example.test",
        "Authorization",
    ] {
        assert!(
            !rendered.contains(marker),
            "the child request leaked {marker}"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

async fn child_system_texts(settings: Settings, label: &str) -> Vec<String> {
    let root = std::env::temp_dir().join(format!("bh-child-{label}-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let resolve: RoleResolver = {
        let seen = Arc::clone(&seen);
        Arc::new(move |_, _| {
            let provider = Arc::new(Answering {
                seen: Arc::clone(&seen),
                mode: Mode::Answer,
            });
            Box::pin(async move {
                Ok(ResolvedChild {
                    price: None,
                    provider,
                    renew: Box::new(|| Box::pin(async { None })),
                    output_limit: 16_000,
                    context_limit: Some(200_000),
                    efforts: Vec::new(),
                })
            })
        })
    };
    let runtime = Arc::new(Runtime {
        settings,
        resolve,
        learning: None,
        children: std::sync::Mutex::new(std::collections::HashMap::new()),
    });
    let mut context = RunContext::root("root-run".to_owned());
    context.delegates = Some(runtime);
    let approvals = Approvals::default();
    let agent = Agent {
        session: "session",
        project: Some(&root),
        permission: PermissionMode::Allow,
        shell: bh_tools::Shell::Auto,
        review: None,
        approvals: &approvals,
        cancel: CancellationToken::new(),
        correlation: "test",
        store: None,
        tasks: Some(Arc::new(Registry::default())),
        todos: None,
        extensions: None,
        text_tools: false,
        run: Some(&context),
    };
    let result = super::execute(
        &agent,
        0,
        &call("reviewer"),
        &super::tests::Recording::default(),
    )
    .await;
    assert!(
        matches!(result, CallOutcome::Result(ContentBlock::ToolResult(result)) if !result.is_error)
    );
    std::fs::remove_dir_all(root).unwrap();
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 1);
    requests[0]
        .system
        .segments
        .iter()
        .map(|segment| segment.text.clone())
        .collect()
}

#[tokio::test]
async fn child_agents_follow_the_professional_coding_standard_only_when_it_is_on() {
    let off = child_system_texts(Settings::default(), "standard-off").await;
    assert!(
        off.iter()
            .all(|text| !text.contains("Professional coding standard"))
    );
    let on = child_system_texts(
        Settings {
            professional_coding: true,
            ..Settings::default()
        },
        "standard-on",
    )
    .await;
    assert_eq!(on.len(), off.len() + 1);
    assert!(on[2].starts_with("Professional coding standard"));
}
