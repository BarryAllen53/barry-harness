#![allow(clippy::too_many_lines)]

use leptos::{ev, html::Button, prelude::*, task::spawn_local};

use crate::{
    components::{
        catalog::Catalog,
        icon::{Icon, IconName},
        services::{ServiceList, list_note},
        update_banner::Updates,
        update_panel::UpdatePanel,
    },
    ipc,
};

const PROVIDERS: [(&str, &str); 4] = [
    ("anthropic", "Anthropic"),
    ("openai", "OpenAI"),
    ("gemini", "Google"),
    ("antigravity", "Antigravity"),
];

use bh_types::CONNECTORS;

fn has_connector(rows: &[serde_json::Value], id: &str, url: &str) -> bool {
    rows.iter().any(|row| {
        row["id"] == id
            || row["url"]
                .as_str()
                .is_some_and(|known| known.trim_end_matches('/') == url.trim_end_matches('/'))
    })
}

#[cfg(test)]
mod connector_tests {
    use super::*;
    #[test]
    fn presets_are_valid_and_unique() {
        let mut rows = Vec::new();
        for (id, name, url) in CONNECTORS {
            assert!(!has_connector(&rows, id, url));
            let row = serde_json::json!({"id":id,"name":name,"transport":"http","url":url});
            serde_json::from_value::<bh_types::McpServerSpec>(row.clone())
                .unwrap()
                .validate()
                .unwrap();
            rows.push(row);
            assert!(has_connector(&rows, "different", url));
        }
    }
}

const LOCAL_HUB_PROVIDER: &str = "antigravity";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Providers,
    Instructions,
    Context,
    Tools,
    Memory,
    Extensions,
    Agents,
    Appearance,
    Dictation,
    Notifications,
    Remote,
    Logs,
    About,
}

const TABS: [(Tab, &str, &str); 13] = [
    (Tab::Providers, "providers", "Providers"),
    (Tab::Extensions, "extensions", "Extensions"),
    (Tab::Agents, "agents", "Agents"),
    (Tab::Remote, "remote", "Remote"),
    (Tab::Instructions, "instructions", "Instructions"),
    (Tab::Context, "context", "Context"),
    (Tab::Tools, "tools", "Tools and safety"),
    (Tab::Memory, "memory", "Memory and cache"),
    (Tab::Appearance, "appearance", "Appearance"),
    (Tab::Dictation, "dictation", "Dictation"),
    (Tab::Notifications, "notifications", "Notifications"),
    (Tab::Logs, "logs", "Logs"),
    (Tab::About, "about", "About"),
];

/// Navigation groups, in the same order as `TABS` so the arrow keys follow the
/// visible list.
const GROUPS: [(&str, &[Tab]); 4] = [
    (
        "Connections",
        &[Tab::Providers, Tab::Extensions, Tab::Agents, Tab::Remote],
    ),
    (
        "Conversation",
        &[Tab::Instructions, Tab::Context, Tab::Tools, Tab::Memory],
    ),
    (
        "Device",
        &[Tab::Appearance, Tab::Dictation, Tab::Notifications],
    ),
    ("System", &[Tab::Logs, Tab::About]),
];

fn tab_description(tab: Tab) -> &'static str {
    match tab {
        Tab::Providers => "Connect model providers and manage accounts.",
        Tab::Extensions => "Manage connectors, MCP servers, skills and plugins.",
        Tab::Agents => "Set up helper agents, subagent models and project notes.",
        Tab::Remote => "Control Barry from a browser on another device.",
        Tab::Instructions => "Shape how Barry writes and which rules it follows.",
        Tab::Context => "Control what fits in the conversation and how output is trimmed.",
        Tab::Tools => "Allow tools, web search and automation, and review safety limits.",
        Tab::Memory => "Choose what Barry remembers and how prompts are cached.",
        Tab::Appearance => "Change the theme, text size and conversation layout.",
        Tab::Dictation => "Choose the speech model and microphone for voice input.",
        Tab::Notifications => "Decide when and how Barry notifies you.",
        Tab::Logs => "Review diagnostics and choose what Barry records.",
        Tab::About => "Check for updates and learn where your data lives.",
    }
}

#[component]
fn TabBar(tab: RwSignal<Tab>, buttons: [NodeRef<Button>; 13]) -> impl IntoView {
    let on_keydown = move |event: ev::KeyboardEvent| {
        let current = tab.get_untracked();
        let index = TABS
            .iter()
            .position(|(value, _, _)| *value == current)
            .unwrap_or(0);
        let next = match event.key().as_str() {
            "ArrowRight" => (index + 1) % TABS.len(),
            "ArrowLeft" => (index + TABS.len() - 1) % TABS.len(),
            "Home" => 0,
            "End" => TABS.len() - 1,
            _ => return,
        };
        event.prevent_default();
        tab.set(TABS[next].0);
        if let Some(element) = buttons[next].get() {
            let _ = element.focus();
        }
    };
    view! {
        <select class="mobile-settings" aria-label="Settings section" on:change=move |event| {
            let choice = event_target_value(&event);
            if let Some((value, _, _)) = TABS.iter().find(|(_, id, _)| *id == choice) {
                tab.set(*value);
            }
        }>
            {TABS.into_iter().map(|(value,id,label)| view! {
                <option value=id selected=move || tab.get()==value>{label}</option>
            }).collect_view()}
        </select>
        <nav class="settings-nav" aria-label="Settings sections">
            <div class="settings-tabs" role="tablist" aria-label="Settings sections" on:keydown=on_keydown>
                {GROUPS
                    .iter()
                    .map(|(group, items)| {
                        view! {
                            <p class="settings-nav-group" role="presentation">{*group}</p>
                            {items
                                .iter()
                                .map(|value| {
                                    let index = TABS
                                        .iter()
                                        .position(|(tab_value, _, _)| tab_value == value)
                                        .unwrap_or(0);
                                    let (_, id, label) = TABS[index];
                                    let value = *value;
                                    view! {
                                        <button
                                            type="button"
                                            class="settings-nav-item"
                                            role="tab"
                                            id=format!("settings-tab-{id}")
                                            aria-controls=format!("settings-panel-{id}")
                                            aria-selected=move || (tab.get() == value).to_string()
                                            tabindex=move || if tab.get() == value { "0" } else { "-1" }
                                            node_ref=buttons[index]
                                            on:click=move |_| tab.set(value)
                                        >
                                            {label}
                                        </button>
                                    }
                                })
                                .collect_view()}
                        }
                    })
                    .collect_view()}
            </div>
        </nav>
    }
}

const LOG_LEVELS: [(&str, &str); 5] = [
    ("errors", "Only errors"),
    ("warnings", "Errors and warnings"),
    ("normal", "Normal (recommended)"),
    ("detailed", "Detailed"),
    ("everything", "Everything (very large)"),
];

#[allow(clippy::cast_precision_loss)]
fn log_size(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

const THEMES: [(&str, &str); 4] = [
    ("system", "System"),
    ("light", "Light"),
    ("dark", "Dark"),
    ("contrast", "High contrast"),
];

const ROLES: [&str; 5] = [
    "researcher",
    "architect",
    "implementer",
    "reviewer",
    "tester",
];

fn role_name(role: &str) -> &'static str {
    match role {
        "researcher" => "Researcher",
        "architect" => "Architect",
        "implementer" => "Developer",
        "reviewer" => "Reviewer",
        _ => "Tester",
    }
}

fn role_provider(settings: &ipc::Settings, role: &str) -> String {
    settings
        .trio
        .agents
        .models
        .get(role)
        .map_or_default(|target| target.provider.clone())
}

fn role_model(settings: &ipc::Settings, role: &str) -> String {
    settings
        .trio
        .agents
        .models
        .get(role)
        .map_or_default(|target| target.model.clone())
}

fn set_role_provider(settings: &mut ipc::Settings, role: &str, provider: String) {
    if provider.is_empty() {
        settings.trio.agents.models.remove(role);
    } else {
        settings.trio.agents.models.insert(
            role.to_owned(),
            ipc::RoleModel {
                provider,
                model: String::new(),
            },
        );
    }
}

fn set_role_model(settings: &mut ipc::Settings, role: &str, model: String) {
    if let Some(target) = settings.trio.agents.models.get_mut(role) {
        target.model = model;
    }
}

fn incomplete_roles(settings: &ipc::Settings) -> String {
    if !settings.trio.enabled || !settings.trio.agents.enabled {
        return String::new();
    }
    let missing: Vec<&str> = ROLES
        .iter()
        .copied()
        .filter(|role| {
            !role_provider(settings, role).is_empty() && role_model(settings, role).is_empty()
        })
        .map(role_name)
        .collect();
    if missing.is_empty() {
        String::new()
    } else {
        format!("Choose a model for {} to continue.", missing.join(", "))
    }
}

#[component]
pub fn SettingsView(
    settings: RwSignal<Option<ipc::Settings>>,
    statuses: RwSignal<Vec<ipc::SignInStatus>>,
    catalog: Catalog,
    updates: Updates,
    on_close: Callback<()>,
    close_requested: RwSignal<bool>,
) -> impl IntoView {
    let tab = RwSignal::new(
        if settings.with_untracked(|s| s.as_ref().is_some_and(|s| s.permission_mode == "custom")) {
            Tab::Tools
        } else {
            Tab::Providers
        },
    );
    let tab_buttons = [NodeRef::<Button>::new(); 13];
    let message = RwSignal::new(None::<String>);
    let log_entries = RwSignal::new(Vec::<ipc::LogEntry>::new());
    let log_info = RwSignal::new(None::<ipc::LogInfo>);
    let log_note = RwSignal::new(None::<String>);
    let refresh_logs = move || {
        spawn_local(async move {
            match ipc::logs_recent(40).await {
                Ok(list) => log_entries.set(list),
                Err(error) => log_note.set(Some(format!(
                    "Could not read recent problems. {}",
                    error.message
                ))),
            }
            if let Ok(info) = ipc::logs_info().await {
                log_info.set(Some(info));
            }
        });
    };
    Effect::new(move |_| {
        if tab.get() == Tab::Logs {
            refresh_logs();
        }
    });
    let claude = RwSignal::new(None::<ipc::ClaudeStatus>);
    let claude_url = RwSignal::new(String::new());
    let claude_code = RwSignal::new(String::new());
    let codex = RwSignal::new(None::<ipc::CodexStatus>);
    let switching_workspace = RwSignal::new(false);
    let codex_error = RwSignal::new(None::<String>);
    let codex_link = RwSignal::new(None::<ipc::CodexSignIn>);
    let draft = RwSignal::new(settings.get_untracked().unwrap_or_default());
    let initial = draft.get_untracked();
    let providers = RwSignal::new(Vec::<ipc::ProviderInfo>::new());
    let provider_error = RwSignal::new(None::<String>);
    let extensions = RwSignal::new(None::<ipc::ExtensionsView>);
    let extension_error = RwSignal::new(None::<String>);
    let learnings = RwSignal::new(Vec::<ipc::LearningView>::new());
    let learning_error = RwSignal::new(None::<String>);
    let new_server_id = RwSignal::new(String::new());
    let new_server_command = RwSignal::new(String::new());
    let new_server_args = RwSignal::new(String::new());
    let new_server_url = RwSignal::new(String::new());
    let new_server_http = RwSignal::new(false);
    let new_server_oauth = RwSignal::new(false);
    let sso = RwSignal::new(None::<ipc::SsoStatus>);
    let sso_error = RwSignal::new(None::<String>);
    let custom_agents = RwSignal::new(Vec::<ipc::CustomAgentView>::new());
    let refresh_sso = move || {
        spawn_local(async move {
            match ipc::sso_status().await {
                Ok(status) => {
                    sso.set(Some(status));
                    sso_error.set(None);
                }
                Err(error) => sso_error.set(Some(error.message)),
            }
        });
    };
    let refresh_custom_agents = move || {
        let path = draft.with_untracked(ipc::Settings::extension_project);
        spawn_local(async move {
            match ipc::custom_agents_list(path.as_deref()).await {
                Ok(list) => custom_agents.set(list),
                Err(_) => custom_agents.set(Vec::new()),
            }
        });
    };
    Effect::new(move |_| {
        if tab.get() == Tab::Providers {
            refresh_sso();
        }
        if tab.get() == Tab::Agents {
            refresh_custom_agents();
        }
    });

    let project = Memo::new(move |_| draft.with(ipc::Settings::extension_project));
    let project_path = move || project.get_untracked();
    let generation = RwSignal::new(0_u64);
    let refresh_extensions = move || {
        let path = project_path();
        generation.update(|id| *id += 1);
        let request = generation.get_untracked();
        spawn_local(async move {
            let result = ipc::extensions_get(path.as_deref()).await;
            if generation.try_get_untracked() != Some(request)
                || project.try_get_untracked() != Some(path)
            {
                return;
            }
            match result {
                Ok(view) => {
                    extensions.set(Some(view));
                    extension_error.set(None);
                }
                Err(error) => {
                    extensions.set(None);
                    extension_error.set(Some(error.message));
                }
            }
        });
    };
    StoredValue::new_local(ipc::listen_extensions_changed(move || {
        match tab.try_get_untracked() {
            Some(Tab::Extensions) => refresh_extensions(),
            Some(Tab::Agents) => refresh_custom_agents(),
            _ => {}
        }
    }));
    let refresh_learnings = move || {
        let Some(project) = project_path() else {
            learnings.set(Vec::new());
            return;
        };
        spawn_local(async move {
            match ipc::learning_list(&project).await {
                Ok(list) => learnings.set(list),
                Err(error) => learning_error.set(Some(error.message)),
            }
        });
    };
    Effect::new(move |_| match tab.get() {
        Tab::Extensions | Tab::Agents => {
            project.track();
            extensions.set(None);
            refresh_extensions();
            refresh_learnings();
        }
        _ => {}
    });
    let decide_learning = move |id: &str, status: &'static str| {
        let Some(project) = project_path() else {
            return;
        };
        let id = id.to_owned();
        spawn_local(async move {
            match ipc::learning_decide(&project, &id, status).await {
                Ok(_) => refresh_learnings(),
                Err(error) => learning_error.set(Some(error.message)),
            }
        });
    };

    let refresh_providers = move || {
        spawn_local(async move {
            match ipc::providers_list().await {
                Ok(list) => providers.set(list),
                Err(error) => provider_error.set(Some(error.message)),
            }
        });
    };
    Effect::new(move |_| refresh_providers());

    let refresh_claude = move || {
        spawn_local(async move {
            match ipc::claude_status().await {
                Ok(status) => claude.set(Some(status)),
                Err(error) => message.set(Some(error.message)),
            }
        });
    };
    Effect::new(move |_| refresh_claude());
    let refresh_codex = move || {
        codex_error.set(None);
        codex.set(None);
        spawn_local(async move {
            match ipc::codex_status().await {
                Ok(status) => codex.set(Some(status)),
                Err(error) => codex_error.set(Some(error.message)),
            }
        });
    };
    Effect::new(move |_| refresh_codex());
    let finish_claude = move |status: ipc::ClaudeStatus| {
        claude_url.set(String::new());
        claude_code.set(String::new());
        claude.set(Some(status));
        message.set(Some("Signed in.".to_owned()));
        catalog.retry(None);
    };

    let refresh = move || {
        spawn_local(async move {
            match ipc::credential_state().await {
                Ok(list) => {
                    statuses.set(list);
                    catalog.retry(None);
                }
                Err(error) => message.set(Some(error.message)),
            }
        });
    };

    let saved = StoredValue::new(initial.clone());
    let in_flight = StoredValue::new(false);
    let debounce = StoredValue::new(0_u64);
    Effect::new(move |_| {
        draft.track();
        debounce.update_value(|generation| *generation += 1);
        let generation = debounce.get_value();
        leptos::prelude::set_timeout(
            move || {
                if debounce.try_get_value() == Some(generation) {
                    persist(draft, settings, message, saved, in_flight, close_requested);
                }
            },
            std::time::Duration::from_millis(350),
        );
    });
    Effect::new(move |_| {
        if close_requested.get() {
            persist(draft, settings, message, saved, in_flight, close_requested);
        }
    });
    Effect::new(move |_| {
        let Some(loaded) = settings.get() else {
            return;
        };
        if loaded != draft.get_untracked() && draft.get_untracked() == saved.get_value() {
            saved.update_value(|last| *last = loaded.clone());
            draft.set(loaded);
        }
    });
    on_cleanup(move || {
        if saved.try_get_value().is_some() {
            persist(draft, settings, message, saved, in_flight, close_requested);
        }
    });

    let status_of = move |provider: &str| {
        statuses.with(|list| {
            list.iter()
                .find(|status| status.provider == provider)
                .cloned()
        })
    };

    view! {
            <section class="settings" aria-label="Settings">
                <TabBar tab=tab buttons=tab_buttons />
                <div class="settings-main">
                <header class="settings-header">
                    <div class="settings-heading">
                        <p class="settings-eyebrow">"Settings"</p>
                        <h1 class="chat-title settings-title" tabindex="-1">
                            {move || {
                                TABS
                                    .iter()
                                    .find(|(value, _, _)| *value == tab.get())
                                    .map_or("Settings", |(_, _, label)| *label)
                            }}
                        </h1>
                        <p class="settings-subtitle">{move || tab_description(tab.get())}</p>
                    </div>
                    <button
                        type="button"
                        class="button settings-back"
                        aria-label="Back to chat"
                        on:click=move |_| on_close.run(())
                    >
                        <Icon name=IconName::ChevronLeft />
                        <span>"Back to chat"</span>
                    </button>
                </header>
                <div class="settings-body">
                <div role="tabpanel" id="settings-panel-dictation" aria-labelledby="settings-tab-dictation" hidden=move || tab.get()!=Tab::Dictation>
                    <Show when=move||tab.get()==Tab::Dictation><DictationPanel draft=draft /></Show>
                </div>
                <div role="tabpanel" id="settings-panel-instructions" aria-labelledby="settings-tab-instructions" hidden=move || tab.get() != Tab::Instructions>
                    <fieldset class="settings-group">
                        <legend>"Instructions"</legend>
                        <label class="field">
                            <span>"Custom instructions"</span>
                            <textarea
                                rows="3"
                                prop:value=move || draft.get().system_prompt
                                on:input=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| current.system_prompt = value);
                                }
                            ></textarea>
                        </label>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().humanizer
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.humanizer = value);
                                }
                            />
                            <span>"Write in a natural, human voice"</span>
                        </label>
                        <p class="settings-note">
                            "Barry answers in plain, direct language, matches the language you write in, and avoids stock phrases and filler. Code and commands are never changed. Turn this off for the model's default style."
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().simple_replies
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.simple_replies = value);
                                }
                            />
                            <span>"Keep replies simple"</span>
                        </label>
                        <p class="settings-note">
                            "Barry leads with the result and leaves out debugging steps, logs and technical detail unless you ask for them. Failures and risks are still reported. Turn this off when you are debugging and want the full picture."
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().professional_coding
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.professional_coding = value);
                                }
                            />
                            <span>"Professional coding standard"</span>
                        </label>
                        <p class="settings-note">
                            "Every provider, and every helper agent, writes finished, tested, production-grade code: no comments, no placeholders or drafts, careful error handling and security, tests for every change, and a check of the build and tests before reporting. Barry also finishes the whole request in one turn: it waits for builds and other background work, then checks whether anything you asked for is still open and carries on if so. That check sends one small extra request to your model after a turn that used tools. Your project's own rules still come first."
                        </p>
                    </fieldset>
                </div>

                <div role="tabpanel" id="settings-panel-context" aria-labelledby="settings-tab-context" hidden=move || tab.get() != Tab::Context>
                    <fieldset class="settings-group">
                        <legend>"Context compaction"</legend>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().compaction.auto
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.compaction.auto = value);
                                }
                            />
                            <span>"Compact the context automatically"</span>
                        </label>
                        <p class="settings-note">
                            "Long conversations are summarized before they fill the model window. Turn this off to compact only when you press Compact context or run /compact."
                        </p>
                        <label class="field">
                            <span>"Keep this share of the window free (%)"</span>
                            <input
                                type="number"
                                min="1"
                                max="99"
                                step="1"
                                prop:value=move || draft.get().compaction.buffer_percent.to_string()
                                on:change=move |event| {
                                    let value = event_target_value(&event);
                                    if let Ok(parsed) = value.trim().parse::<u8>() {
                                        draft.update(|current| current.compaction.buffer_percent = parsed);
                                    }
                                }
                            />
                        </label>
                        <p class="settings-note">
                            "A share of each model's window, so one value fits small and large models. At 15, a 100k model compacts near 84k tokens and a 1M model near 850k. Values are limited to 1 to 99, and at least 16,000 tokens are always kept free."
                        </p>
                        <label class="field">
                            <span>"Keep recent conversation (tokens)"</span>
                            <input
                                type="number"
                                min="2000"
                                max="200000"
                                step="1000"
                                prop:value=move || draft.get().compaction.keep_tokens.to_string()
                                on:change=move |event| {
                                    let value = event_target_value(&event);
                                    if let Ok(parsed) = value.trim().parse::<u32>() {
                                        draft.update(|current| current.compaction.keep_tokens = parsed);
                                    }
                                }
                            />
                        </label>
                        <p class="settings-note">
                            "The most recent part of the conversation stays word for word beside the summary. Larger values keep more exact detail and leave less room for new work. Values are limited to 2,000 to 200,000 tokens."
                        </p>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Tool output compression"</legend>
                        <label class="field">
                            <span>"Compression profile"</span>
                            <select
                                prop:value=move || draft.get().compaction.profile.as_str()
                                on:change=move |event| compression_profile_changed(draft, &event_target_value(&event))
                            >
                                <option value="disabled" selected=move || draft.get().compaction.profile == ipc::CompressionProfile::Disabled>"Disabled"</option>
                                <option value="conservative" selected=move || draft.get().compaction.profile == ipc::CompressionProfile::Conservative>"Conservative"</option>
                                <option value="balanced" selected=move || draft.get().compaction.profile == ipc::CompressionProfile::Balanced>"Balanced"</option>
                                <option value="aggressive" selected=move || draft.get().compaction.profile == ipc::CompressionProfile::Aggressive>"Aggressive"</option>
                                <option value="maximum" selected=move || draft.get().compaction.profile == ipc::CompressionProfile::Maximum>"Maximum"</option>
                                <option value="custom" selected=move || draft.get().compaction.profile == ipc::CompressionProfile::Custom>"Custom"</option>
                            </select>
                        </label>
                        <p class="settings-note">"Aggressive is the default and removes repeated progress while keeping failures and diagnostics. Conservative keeps larger previews and removes only obvious noise. Maximum returns the smallest summaries and still keeps failures, exit codes and recovery of the original output. Changing any option below switches the profile to Custom."</p>
                        <label class="field field-inline">
                            <input type="checkbox" prop:checked=move || draft.get().compaction.filter_commands
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.filter_commands = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Enable output compression"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" prop:checked=move || draft.get().compaction.detect_commands
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.detect_commands = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Detect supported commands automatically"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" prop:checked=move || draft.get().compaction.native_filters
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.native_filters = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Use native command filters"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" prop:checked=move || draft.get().compaction.generic_fallback
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.generic_fallback = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Use generic fallback compression"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" prop:checked=move || draft.get().compaction.allow_recovery
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.allow_recovery = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Allow original output recovery"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" prop:checked=move || draft.get().compaction.track_savings
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.track_savings = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Track compression savings"</span>
                        </label>
                        <p class="settings-note">"Command exit codes, original output preservation and duplicate compression prevention are always enforced."</p>
                        <label class="field field-inline">
                            <input type="checkbox" disabled=move || !draft.get().compaction.filter_commands
                                prop:checked=move || draft.get().compaction.compress_git
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.compress_git = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Compress Git output"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" disabled=move || !draft.get().compaction.filter_commands
                                prop:checked=move || draft.get().compaction.compress_build
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.compress_build = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Compress build output"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" disabled=move || !draft.get().compaction.filter_commands
                                prop:checked=move || draft.get().compaction.compress_tests
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.compress_tests = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Compress test output"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" disabled=move || !draft.get().compaction.filter_commands
                                prop:checked=move || draft.get().compaction.compress_diagnostics
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.compress_diagnostics = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Compress compiler diagnostics"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" disabled=move || !draft.get().compaction.filter_commands
                                prop:checked=move || draft.get().compaction.compress_packages
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.compress_packages = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Compress package manager output"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" disabled=move || !draft.get().compaction.filter_commands
                                prop:checked=move || draft.get().compaction.compress_search
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.compress_search = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Compress search results"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" disabled=move || !draft.get().compaction.filter_commands
                                prop:checked=move || draft.get().compaction.compress_listings
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.compress_listings = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Compress directory listings"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" disabled=move || !draft.get().compaction.filter_commands
                                prop:checked=move || draft.get().compaction.compress_infra
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.compress_infra = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Compress infrastructure output"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" disabled=move || !draft.get().compaction.filter_commands
                                prop:checked=move || draft.get().compaction.compress_logs
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.compress_logs = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Compress repetitive logs"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" disabled=move || !draft.get().compaction.filter_commands
                                prop:checked=move || draft.get().compaction.compress_mcp_text
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.compress_mcp_text = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Compress supported MCP text results"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" disabled=move || !draft.get().compaction.filter_commands
                                prop:checked=move || draft.get().compaction.compress_web_text
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| {
                                        current.compaction.compress_web_text = value;
                                        current.compaction.profile = ipc::CompressionProfile::Custom;
                                    });
                                } />
                            <span>"Compress supported web text results"</span>
                        </label>
                        <p class="settings-note">"Compression runs locally on output that was already captured. It never reruns a command, never changes exit codes and never hides a failure behind a summary. The original output stays recoverable through the run's search index, and nothing is sent to an external service."</p>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Context management"</legend>
                        <label class="field field-inline">
                            <input type="checkbox" prop:checked=move || draft.get().compaction.index_results
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.compaction.index_results = value);
                                } />
                            <span>"Index tool results locally and send previews"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" prop:checked=move || draft.get().compaction.history_tree
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.compaction.history_tree = value);
                                } />
                            <span>"Search and expand earlier conversation summaries"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" prop:checked=move || draft.get().compaction.selective_pruning
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.compaction.selective_pruning = value);
                                } />
                            <span>"Allow the model to summarize selected older tool results"</span>
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox" prop:checked=move || draft.get().compaction.batch_pruning
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.compaction.batch_pruning = value);
                                } />
                            <span>"Batch older history cleanup to preserve prompt cache prefixes"</span>
                        </label>
                        <p class="settings-note">"The local search index lives only for the current run. The model can retrieve original text from it. Selective summaries require indexing. Cleanup batches cover four turns."</p>
                        <label class="field">
                            <span>"Tool preview size in bytes (2,048–131,072)"</span>
                            <input type="number" min="2048" max="131072" step="1"
                                prop:value=move || draft.get().compaction.preview_bytes.to_string()
                                on:change=move |event| {
                                    if let Ok(parsed) = event_target_value(&event).parse::<u32>() {
                                        draft.update(|current| current.compaction.preview_bytes = parsed.clamp(2048, 131_072));
                                    }
                                } />
                        </label>
                        <label class="field">
                            <span>"Recent turns protected from history cleanup (1–32)"</span>
                            <input type="number" min="1" max="32" step="1"
                                prop:value=move || draft.get().compaction.protected_turns.to_string()
                                on:change=move |event| {
                                    if let Ok(parsed) = event_target_value(&event).parse::<u8>() {
                                        draft.update(|current| current.compaction.protected_turns = parsed.clamp(1, 32));
                                    }
                                } />
                        </label>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Spending limits"</legend>
                        {budget_field(draft, "Per conversation (US dollars)", |budget| &mut budget.conversation_usd)}
                        {budget_field(draft, "In any 24 hours (US dollars)", |budget| &mut budget.day_usd)}
                        <p class="settings-note">
                            "Barry stops before the next request once the cost reaches a limit, so a single request can go a little over. Costs come from the provider when it reports them, otherwise from its prices. Requests on a plan or with a model that has no known price are not counted, and neither are image and video generation. Leave a field empty for no limit."
                        </p>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Cheaper model"</legend>
                        <label class="field">
                            <span>"Model to switch to"</span>
                            <select on:change=move |event| {
                                let value = event_target_value(&event);
                                draft.update(|current| current.saver.model = value);
                            }>
                                <option value="" selected=move || draft.with(|current| current.saver.model.is_empty())>"Off"</option>
                                {move || cheaper_models(&catalog.models.get(), &draft.with(|current| current.saver.model.clone()))
                                    .into_iter()
                                    .map(|value| {
                                        let shown = value.clone();
                                        let chosen = value.clone();
                                        view! { <option value=value selected=move || draft.with(|current| current.saver.model == chosen)>{shown}</option> }
                                    })
                                    .collect_view()}
                            </select>
                        </label>
                        {saver_toggle(draft, "For short, simple questions", |saver| &mut saver.simple_questions)}
                        {saver_toggle(draft, "When a spending limit is close", |saver| &mut saver.near_limit)}
                        <p class="settings-note">
                            "Barry uses this model for that one message and says so under the answer. The model you chose stays selected."
                        </p>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Manual limit"</legend>
                        <label class="field">
                            <span>"Compact after this many tokens"</span>
                            <input
                                type="number"
                                min="4000"
                                max="2000000"
                                step="1000"
                                placeholder="Automatic (the buffer share above)"
                                prop:value=move || {
                                    draft
                                        .get()
                                        .compact_tokens
                                        .map_or_default(|tokens| tokens.to_string())
                                }
                                on:change=move |event| {
                                    let value = event_target_value(&event);
                                    let parsed = value
                                        .trim()
                                        .parse::<u32>()
                                        .ok()
                                        .filter(|tokens| *tokens > 0);
                                    draft.update(|current| current.compact_tokens = parsed);
                                }
                            />
                        </label>
                        <p class="settings-note">
                            "A smaller cap than the automatic threshold. Older messages are summarized once a request reaches this size. Leave it empty to use the buffer share only. Values are limited to 4,000 to 2,000,000 tokens."
                        </p>
                    </fieldset>
                </div>

                <div role="tabpanel" id="settings-panel-tools" aria-labelledby="settings-tab-tools" hidden=move || tab.get() != Tab::Tools>
                    <CustomPermissions draft=draft/>
                    <fieldset class="settings-group">
                        <legend>"Global tool rules and hooks"</legend>
                        <label class="field">
                            <span>"Tool rules (one per line)"</span>
                            <textarea
                                rows="3"
                                prop:value=move || draft.get().tool_rules.join("\n")
                                on:input=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| {
                                        current.tool_rules = value
                                            .lines()
                                            .map(str::trim)
                                            .filter(|line| !line.is_empty())
                                            .map(str::to_owned)
                                            .collect();
                                    });
                                }
                            ></textarea>
                        </label>
                        <p class="settings-note">
                            "Match a tool by name, optionally with a text pattern: run_shell(git *), read_file(src/*), web_fetch(https://example.com/*). Use * for any text and ? for one character. Start a rule with ! to refuse it, or with ? to always ask first, even when tools are allowed. An allow rule runs without asking; an ask rule beats an allow rule, and a deny rule always wins."
                        </p>
                        <label class="field">
                            <span>"Before a tool runs (command)"</span>
                            <input
                                type="text"
                                autocomplete="off"
                                prop:value=move || draft.get().tool_hook
                                on:input=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| current.tool_hook = value);
                                }
                            />
                        </label>
                        <p class="settings-note">
                            "Runs before tools that change files or start commands. BH_TOOL and BH_TOOL_ARGS name the tool and its arguments; a non-zero exit refuses the tool."
                        </p>
                        <p class="settings-note">
                            "For hooks on more events, create hooks.json in %APPDATA%\\BarryHarness. Events are SessionStart, UserPromptSubmit, PreToolUse, PermissionRequest, PostToolUse, SubagentStart, SubagentStop, PreCompact, PostCompact and Stop. Each hook receives a JSON description of the event on standard input, and exit code 2 blocks the action and shows what the hook wrote to standard error. Hooks from a project's .barry\\hooks.json only run after you set trustProjectHooks to true in that file."
                        </p>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Automation"</legend>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().graphify_auto
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.graphify_auto = value);
                                }
                            />
                            <span>"Keep the project map up to date"</span>
                        </label>
                        <p class="settings-note">
                            "Update the project map after files change, so Barry can find its way around."
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().elevated_shell
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.elevated_shell = value);
                                }
                            />
                            <span>"Run shell commands as administrator"</span>
                        </label>
                        <p class="settings-note">
                            "Runs commands through gsudo or sudo. The system may ask for permission the first time. Leave this off unless a task needs administrator rights."
                        </p>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Web search"</legend>
                        <label class="field">
                            <span>"Search provider"</span>
                            <select
                                prop:value=move || draft.get().web_search.provider
                                on:change=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| current.web_search.provider = value);
                                }
                            >
                                <option value="duckduckgo">"DuckDuckGo, then Bing (no key)"</option>
                                <option value="bing">"Bing (no key)"</option>
                                <option value="searx">"SearXNG (local or self-hosted)"</option>
                                <option value="disabled">"Disabled"</option>
                            </select>
                        </label>
                        <label class="field">
                            <span>"SearXNG endpoint"</span>
                            <input
                                type="url"
                                placeholder="http://127.0.0.1:8080"
                                prop:value=move || draft.get().web_search.endpoint
                                on:input=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| current.web_search.endpoint = value);
                                }
                            />
                        </label>
                        <p class="settings-note">
                            "DuckDuckGo and Bing work without a key. DuckDuckGo sometimes answers with a bot check, and then the search falls back to Bing. SearXNG only needs an endpoint; JSON output must be enabled there. Leave the endpoint empty unless SearXNG is selected."
                        </p>
                        <label class="field">
                            <span>{move || format!("Results per search: {}", draft.get().web_search.max_results)}</span>
                            <input
                                type="range"
                                min="1"
                                max="10"
                                prop:value=move || draft.get().web_search.max_results.to_string()
                                on:input=move |event| {
                                    let value = event_target_value(&event).parse().unwrap_or(6);
                                    draft.update(|current| current.web_search.max_results = value);
                                }
                            />
                        </label>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Sandbox, outbound data and audit"</legend>
                        <label class="field">
                            <span>"Command sandbox"</span>
                            <select
                                prop:value=move || draft.get().sandbox
                                on:change=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| current.sandbox = value);
                                }
                            >
                                <option value="off">"Off: commands run with Barry's own rights"</option>
                                <option value="restricted">"On: commands can only change files in the project"</option>
                            </select>
                        </label>
                        <p class="settings-note">
                            "With the sandbox on, a command and everything it starts can read your files but can only create, change or delete them inside the project, a temporary folder and the Cargo, npm, pip and uv caches. Windows enforces this. Administrator mode does not apply and terminals are not available. The sandbox does not block the network, and it covers commands, not MCP servers. The first command in a large project can take longer while Windows updates its folder permissions."
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().auto_format
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.auto_format = value);
                                }
                            />
                            <span>"Format files after Barry edits them"</span>
                        </label>
                        <p class="settings-note">
                            "Runs the formatter configured for the project after write_file, edit_file, multi_edit and apply_patch succeed. A formatter.json in the project or in %APPDATA%\\BarryHarness maps file extensions to commands, for example {\".rs\": [\"rustfmt --edition 2021\"], \".go\": \"gofmt -w\"}. Built-in formatters cover common languages when they are installed; a missing formatter is skipped."
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().secret_scanning
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.secret_scanning = value);
                                }
                            />
                            <span>"Mask secrets before they leave the computer"</span>
                        </label>
                        <p class="settings-note">
                            "Scans the conversation and tool results for API keys, tokens and private keys and replaces them with a placeholder before a request is sent to the model provider. What you see in the conversation stays unchanged."
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().audit_log
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.audit_log = value);
                                }
                            />
                            <span>"Write an audit log"</span>
                        </label>
                        <p class="settings-note">
                            "Appends one JSON line per tool decision, settings change, sign-in change and automation run to audit.jsonl in the logs folder. Secret values are never written. Run barry audit in a terminal to read the latest lines."
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().zero_data_retention
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.zero_data_retention = value);
                                }
                            />
                            <span>"Zero data retention: keep turns out of saved history"</span>
                        </label>
                        <p class="settings-note">
                            "Turns are not written to the session file, automatic memory is paused and idle cache warming is turned off, so the conversation lives only while the window is open."
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().egress.block_private
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.egress.block_private = value);
                                }
                            />
                            <span>"Keep web tools off private and local networks"</span>
                        </label>
                        <label class="field">
                            <span>"Allowed hostnames (one per line)"</span>
                            <textarea
                                rows="3"
                                placeholder="api.example.org\n*.internal.example.org"
                                prop:value=move || draft.get().egress.allow_hosts.join("\n")
                                on:input=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| {
                                        current.egress.allow_hosts = value
                                            .lines()
                                            .map(str::trim)
                                            .filter(|line| !line.is_empty())
                                            .map(str::to_owned)
                                            .collect();
                                    });
                                }
                            ></textarea>
                        </label>
                        <p class="settings-note">
                            "web_fetch, web_search and the browser tools refuse localhost, private, link-local and internal addresses by default. List a hostname here to reach it even when it resolves to a private address; * is not accepted on its own. A leading *. matches subdomains."
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().enterprise.sso_required
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.enterprise.sso_required = value);
                                }
                            />
                            <span>"Require single sign-on for model providers"</span>
                        </label>
                        <label class="field">
                            <span>"Identity provider URL"</span>
                            <input
                                type="url"
                                placeholder="https://id.example.org"
                                prop:value=move || draft.get().enterprise.sso_issuer
                                on:input=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| current.enterprise.sso_issuer = value);
                                }
                            />
                        </label>
                        <label class="field">
                            <span>"Application client ID"</span>
                            <input
                                type="text"
                                autocomplete="off"
                                prop:value=move || draft.get().enterprise.sso_client_id
                                on:input=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| current.enterprise.sso_client_id = value);
                                }
                            />
                        </label>
                        <label class="field">
                            <span>"Scopes"</span>
                            <input
                                type="text"
                                autocomplete="off"
                                prop:value=move || draft.get().enterprise.sso_scopes
                                on:input=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| current.enterprise.sso_scopes = value);
                                }
                            />
                        </label>
                        <p class="settings-note">
                            "When required, API keys cannot be entered by hand and providers are reached with the sign-in token from your organization's OpenID Connect identity provider instead. The sign-in button is on the Providers tab."
                        </p>
                        <button
                            type="button"
                            class="button"
                            on:click=move |_| {
                                draft.update(|current| current.enterprise.sso_required = false);
                            }
                        >
                            "Allow API keys again"
                        </button>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Running in the background"</legend>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().close_to_tray
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.close_to_tray = value);
                                }
                            />
                            <span>"Keep running next to the clock when the window is closed"</span>
                        </label>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().automations_background
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.automations_background = value);
                                }
                            />
                            <span>"Start with Windows and run saved automations"</span>
                        </label>
                        <p class="settings-note">
                            "Barry starts hidden when you sign in and waits next to the clock. Automations that are due run even when no conversation is open, and each result is saved as a new conversation. Tool calls that would need your approval are refused in these runs."
                        </p>
                    </fieldset>
                </div>

                <div role="tabpanel" id="settings-panel-memory" aria-labelledby="settings-tab-memory" hidden=move || tab.get() != Tab::Memory>
                    <fieldset class="settings-group">
                        <legend>"Memory, fallback and ignored files"</legend>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().auto_memory
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.auto_memory = value);
                                }
                            />
                            <span>"Let Barry remember things on its own"</span>
                        </label>
                        <p class="settings-note">
                            "Barry saves preferences, corrections and decisions that will matter later, for this project and about you across projects. Turn this off and it saves only when you ask. Notes stay on your computer in .barry\\memory.md and %APPDATA%\\BarryHarness\\memory.md."
                        </p>
                        <label class="field">
                            <span>"Fallback models (one per line, provider/model)"</span>
                            <textarea
                                rows="3"
                                prop:value=move || draft.get().fallback_models.join("\n")
                                on:input=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| {
                                        current.fallback_models = value
                                            .lines()
                                            .map(str::trim)
                                            .filter(|line| !line.is_empty())
                                            .map(str::to_owned)
                                            .collect();
                                    });
                                }
                            ></textarea>
                        </label>
                        <p class="settings-note">
                            "When the chosen model is rate limited, over quota, overloaded or unreachable before it answers, Barry continues the turn with the next model in this list, for example openai/gpt-5. At most five are used. The switch is written to the log."
                        </p>
                        <p class="settings-note">
                            "To keep files away from Barry's read and search tools, list them in a .barryignore file in the project folder, one pattern per line, like .gitignore."
                        </p>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Prompt cache"</legend>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().cache.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.cache.enabled = value);
                                }
                            />
                            <span>"Reuse the unchanged prompt prefix"</span>
                        </label>
                        <p class="settings-note">
                            "Keep tools and instructions stable and reuse matching conversation history when supported. Providers may still cache automatically when this setting is off."
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().cache.long_ttl
                                prop:disabled=move || !draft.get().cache.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.cache.long_ttl = value);
                                }
                            />
                            <span>"Keep the stable prefix for one hour"</span>
                        </label>
                        <p class="settings-note">
                            "Anthropic only. Tools and project instructions survive pauses longer than five minutes. Turn it off to pay the cheaper five minute write when you work in short bursts."
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().cache.extended_retention
                                prop:disabled=move || !draft.get().cache.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.cache.extended_retention = value);
                                }
                            />
                            <span>"Request extended API cache retention"</span>
                        </label>
                        <p class="settings-note">"On supported OpenAI models, request up to 24 hours of retention. This can store cache data on disk. On newer supported models, the 12-hour option costs more to write."</p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().cache.warm_prefix
                                prop:disabled=move || !draft.get().cache.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.cache.warm_prefix = value);
                                }
                            />
                            <span>"Refresh short-lived prefixes during long tool calls"</span>
                        </label>
                        <p class="settings-note">"On the Anthropic API, allow one extra zero-output request after four and a half minutes of tool activity per turn. Cache reads and writes may incur charges."</p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().cache.stored_continuation
                                prop:disabled=move || !draft.get().cache.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.cache.stored_continuation = value);
                                }
                            />
                            <span>"Continue from stored API responses"</span>
                        </label>
                        <p class="settings-note">"Allow the OpenAI Responses API to store responses and reuse them for follow-up tool results. Leave this off to keep response storage disabled."</p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().cache.compatible
                                prop:disabled=move || !draft.get().cache.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.cache.compatible = value);
                                }
                            />
                            <span>"Send cache hints to compatible endpoints"</span>
                        </label>
                        <p class="settings-note">
                            "OpenRouter, LiteLLM and similar gateways may forward cache hints to Anthropic or OpenAI. Some endpoints reject unknown fields with a 400; turn this off if that happens. Local servers usually ignore the hints."
                        </p>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Idle cache warming"</legend>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().idle_warming.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.idle_warming.enabled = value);
                                }
                            />
                            <span>"Keep prompt caches warm while idle"</span>
                        </label>
                        <label class="field">
                            <span>{move || format!("Warm again after {} minutes", draft.get().idle_warming.interval_minutes)}</span>
                            <input
                                type="range"
                                min="1"
                                max="120"
                                prop:value=move || draft.get().idle_warming.interval_minutes.to_string()
                                prop:disabled=move || !draft.get().idle_warming.enabled
                                on:input=move |event| {
                                    let value = event_target_value(&event).parse().unwrap_or(15);
                                    draft.update(|current| current.idle_warming.interval_minutes = value);
                                }
                            />
                        </label>
                        <p class="settings-note">
                            "After an idle period, sends one short request with the saved prompt prefix of up to eight recent conversations so the provider's prompt cache stays warm. No answer is stored. Cache writes may incur charges. Turns off while zero data retention is on."
                        </p>
                    </fieldset>
                </div>

                <div role="tabpanel" id="settings-panel-providers" aria-labelledby="settings-tab-providers" hidden=move || tab.get() != Tab::Providers>
                    <fieldset class="settings-group">
                        <legend>"Organization single sign-on"</legend>
                        <p class="account-status" role="status">
                            {move || match sso.get() {
                                None => "Checking single sign-on".to_owned(),
                                Some(status) if status.signed_in => format!("Signed in with {}", status.issuer),
                                Some(_) => "Not signed in".to_owned(),
                            }}
                        </p>
                        <Show when=move || sso_error.get().is_some()>
                            <p class="settings-message" role="status">{move || sso_error.get().unwrap_or_default()}</p>
                        </Show>
                        <p class="settings-note">
                            "Uses the identity provider URL, client ID and scopes from the Tools tab. Sign in opens your browser and returns here when the provider finishes."
                        </p>
                        <div class="account-row">
                            <button
                                type="button"
                                class="button"
                                on:click=move |_| {
                                    sso_error.set(None);
                                    message.set(Some("Finish signing in in your browser…".to_owned()));
                                    spawn_local(async move {
                                        match ipc::sso_sign_in().await {
                                            Ok(status) => sso.set(Some(status)),
                                            Err(error) => sso_error.set(Some(error.message)),
                                        }
                                        message.set(None);
                                    });
                                }
                            >
                                "Sign in"
                            </button>
                            <button
                                type="button"
                                class="button"
                                on:click=move |_| {
                                    sso_error.set(None);
                                    spawn_local(async move {
                                        match ipc::sso_sign_out().await {
                                            Ok(status) => sso.set(Some(status)),
                                            Err(error) => sso_error.set(Some(error.message)),
                                        }
                                    });
                                }
                            >
                                "Sign out"
                            </button>
                        </div>
                    </fieldset>
    <details class="provider-menu"><summary>"Claude"</summary>
                    <fieldset class="settings-group">
                        <legend>"Account and key"</legend>
                        <div class="account">
                            <h2 class="account-name">"Claude"</h2>
                            <p class="account-status" role="status">
                                {move || match claude.get() {
                                    None => "Checking Claude Code".to_owned(),
                                    Some(status) if !status.installed => {
                                        "Claude Code is not installed".to_owned()
                                    }
                                    Some(status) if status.signed_in => {
                                        let who = status
                                            .email
                                            .unwrap_or_else(|| "this account".to_owned());
                                        match status.plan {
                                            Some(plan) => format!("Signed in as {who} \u{b7} {plan} plan"),
                                            None => format!("Signed in as {who}"),
                                        }
                                    }
                                    Some(_) => "Not signed in".to_owned(),
                                }}
                            </p>
                            <Show when=move || claude.get().is_some_and(|status| !status.installed)>
                                <p class="settings-note">
                                    "Claude runs through Claude Code on your computer, so your own Claude subscription is used. Install Claude Code, then check again."
                                </p>
                                <div class="account-row">
                                    <button
                                        type="button"
                                        class="button button-primary"
                                        on:click=move |_| {
                                            spawn_local(async move {
                                                if let Err(error) = ipc::claude_install().await {
                                                    message.set(Some(error.message));
                                                }
                                            });
                                        }
                                    >
                                        "Install Claude Code"
                                    </button>
                                    <button
                                        type="button"
                                        class="button"
                                        on:click=move |_| refresh_claude()
                                    >
                                        "Check again"
                                    </button>
                                </div>
                            </Show>
                            <Show when=move || {
                                claude.get().is_some_and(|status| status.installed && !status.signed_in)
                            }>
                                <div class="account-row">
                                    <button
                                        type="button"
                                        class="button button-primary"
                                        on:click=move |_| {
                                            spawn_local(async move {
                                                match ipc::claude_sign_in().await {
                                                    Ok(started) => {
                                                        claude_url.set(started.url);
                                                        message.set(Some(
                                                            "Finish the sign-in in the browser. If the page shows a code, paste it below."
                                                                .to_owned(),
                                                        ));
                                                        match ipc::claude_sign_in_wait().await {
                                                            Ok(status) if status.signed_in => finish_claude(status),
                                                            Ok(status) => {
                                                                claude.set(Some(status));
                                                                message.set(Some("The sign-in did not finish.".to_owned()));
                                                            }
                                                            Err(error) => message.set(Some(error.message)),
                                                        }
                                                    }
                                                    Err(error) => message.set(Some(error.message)),
                                                }
                                            });
                                        }
                                    >
                                        "Sign in with Claude"
                                    </button>
                                </div>
                            </Show>
                            <Show when=move || !claude_url.get().is_empty()>
                                <div class="settings-link">
                                    <p>"The browser page for this sign-in:"</p>
                                    <a href=move || claude_url.get() target="_blank" rel="noreferrer">
                                        "Open the sign-in page"
                                    </a>
                                </div>
                                <form
                                    class="account-row"
                                    on:submit=move |event: ev::SubmitEvent| {
                                        event.prevent_default();
                                        let entered = claude_code.get_untracked();
                                        spawn_local(async move {
                                            match ipc::claude_sign_in_code(&entered).await {
                                                Ok(status) => finish_claude(status),
                                                Err(error) => message.set(Some(error.message)),
                                            }
                                        });
                                    }
                                >
                                    <label class="field">
                                        <span>"Code from the browser"</span>
                                        <input
                                            type="text"
                                            autocomplete="off"
                                            prop:value=move || claude_code.get()
                                            on:input=move |event| claude_code.set(event_target_value(&event))
                                        />
                                    </label>
                                    <button type="submit" class="button button-primary">
                                        "Finish sign-in"
                                    </button>
                                </form>
                            </Show>
                            <Show when=move || claude.get().is_some_and(|status| status.signed_in)>
                                <div class="account-row">
                                    <button
                                        type="button"
                                        class="button"
                                        on:click=move |_| {
                                            spawn_local(async move {
                                                match ipc::claude_sign_out().await {
                                                    Ok(status) => {
                                                        claude.set(Some(status));
                                                        message.set(Some("Signed out.".to_owned()));
                                                        catalog.retry(None);
                                                    }
                                                    Err(error) => message.set(Some(error.message)),
                                                }
                                            });
                                        }
                                    >
                                        "Sign out"
                                    </button>
                                </div>
                            </Show>
                        </div>
                    </fieldset>
                </details>

                <details class="provider-menu"><summary>"ChatGPT"</summary>
                    <fieldset class="settings-group">
                        <legend>"Account and key"</legend>
                        <div class="account">
                            <h2 class="account-name">"ChatGPT"</h2>
                            <p class="account-status" role="status">
                                {move || match codex.get() {
                                    None => codex_error.get().unwrap_or_else(|| "Checking Codex".to_owned()),
                                    Some(status) if !status.installed => {
                                        "Codex is not installed".to_owned()
                                    }
                                    Some(status) if status.signed_in => {
                                        let who = status
                                            .email
                                            .unwrap_or_else(|| "this account".to_owned());
                                        match status.plan {
                                            Some(plan) => format!("Signed in as {who} \u{b7} {plan} plan"),
                                            None => format!("Signed in as {who}"),
                                        }
                                    }
                                    Some(_) => "Not signed in".to_owned(),
                                }}
                            </p>
                            <Show when=move || codex_error.get().is_some()>
                                <button
                                    type="button"
                                    class="button"
                                    on:click=move |_| refresh_codex()
                                >
                                    "Check again"
                                </button>
                            </Show>
                            <Show when=move || codex.get().is_some_and(|status| !status.installed)>
                                <p class="settings-note">
                                    "ChatGPT runs through Codex on your computer, so your own ChatGPT plan is used. Install Codex, then check again."
                                </p>
                                <div class="account-row">
                                    <button
                                        type="button"
                                        class="button button-primary"
                                        on:click=move |_| {
                                            spawn_local(async move {
                                                if let Err(error) = ipc::codex_install().await {
                                                    message.set(Some(error.message));
                                                }
                                            });
                                        }
                                    >
                                        "Install Codex"
                                    </button>
                                    <button
                                        type="button"
                                        class="button"
                                        on:click=move |_| refresh_codex()
                                    >
                                        "Check again"
                                    </button>
                                </div>
                            </Show>
                            <Show when=move || {
                                codex.get().is_some_and(|status| status.installed && !status.signed_in)
                            }>
                                <div class="account-row">
                                    <button
                                        type="button"
                                        class="button button-primary"
                                        on:click=move |_| {
                                            spawn_local(async move {
                                                match ipc::codex_sign_in().await {
                                                    Ok(started) => {
                                                        codex_link.set(Some(started));
                                                        message.set(Some(
                                                            "Open the page, then enter the code to finish signing in."
                                                                .to_owned(),
                                                        ));
                                                        let outcome = ipc::codex_sign_in_wait().await;
                                                        codex_link.set(None);
                                                        match outcome {
                                                            Ok(status) if status.signed_in => {
                                                                codex.set(Some(status));
                                                                message.set(Some("Signed in.".to_owned()));
                                                                catalog.codex_changed();
                                                            }
                                                            Ok(status) => {
                                                                codex.set(Some(status));
                                                                message.set(Some("The sign-in did not finish.".to_owned()));
                                                            }
                                                            Err(error) => message.set(Some(error.message)),
                                                        }
                                                    }
                                                    Err(error) => message.set(Some(error.message)),
                                                }
                                            });
                                        }
                                    >
                                        "Sign in with ChatGPT"
                                    </button>
                                </div>
                            </Show>
                            <Show when=move || codex_link.get().is_some()>
                                <div class="settings-link">
                                    <p>
                                        "Your one-time code: "
                                        <strong>
                                            {move || codex_link.get().map_or_else(String::new, |link| link.code)}
                                        </strong>
                                    </p>
                                    <a
                                        href=move || codex_link.get().map_or_else(String::new, |link| link.url)
                                        target="_blank"
                                        rel="noreferrer"
                                    >
                                        "Open the sign-in page"
                                    </a>
                                </div>
                            </Show>
                            <Show when=move || codex.get().is_some_and(|status| status.signed_in)>
                                <p class="settings-note">
                                    "Choose a workspace in your browser when ChatGPT asks. This changes the shared Codex sign-in for other apps too."
                                </p>
                                <div class="account-row">
                                    <button
                                        type="button"
                                        class="button"
                                        on:click=move |_| {
                                            if switching_workspace.get_untracked() {
                                                spawn_local(async move {
                                                    if let Err(error) = ipc::codex_cancel_switch().await {
                                                        message.try_set(Some(error.message));
                                                    }
                                                });
                                                return;
                                            }
                                            switching_workspace.set(true);
                                            spawn_local(async move {
                                                let result = ipc::codex_switch_workspace().await;
                                                switching_workspace.try_set(false);
                                                match result {
                                                    Ok(status) => {
                                                        catalog.codex_changed();
                                                        codex.try_set(Some(status));
                                                        message.try_set(Some("ChatGPT sign-in completed.".to_owned()));
                                                    }
                                                    Err(error) => { message.try_set(Some(error.message)); }
                                                }
                                            });
                                        }
                                    >
                                        {move || if switching_workspace.get() { "Cancel workspace switch" } else { "Switch workspace" }}
                                    </button>
                                    <button
                                        type="button"
                                        class="button"
                                        prop:disabled=move || switching_workspace.get()
                                        on:click=move |_| {
                                            spawn_local(async move {
                                                match ipc::codex_sign_out().await {
                                                    Ok(status) => {
                                                        codex.set(Some(status));
                                                        message.set(Some("Signed out.".to_owned()));
                                                        catalog.codex_changed();
                                                    }
                                                    Err(error) => message.set(Some(error.message)),
                                                }
                                            });
                                        }
                                    >
                                        "Sign out"
                                    </button>
                                </div>
                            </Show>
                        </div>
                    </fieldset>
                </details>

                        {PROVIDERS
                            .into_iter()
                            .filter(|(provider, _)| *provider != LOCAL_HUB_PROVIDER)
                            .map(|(provider, label)| {
                                let key_input = RwSignal::new(String::new());
                                let provider_name = provider.to_owned();
                                let remove_name = provider.to_owned();
                                let signs_in = provider == "gemini";
                                let sign_in_name = provider.to_owned();
                                let code_name = provider.to_owned();
                                view! {
                                    <details class="provider-menu"><summary>{label}</summary>
                                    <fieldset class="settings-group">
                                    <legend>"Account and key"</legend>
                                    <div class="account">
                                        <h2 class="account-name">{label}</h2>
                                        <p class="account-status" role="status">
                                            {move || {
                                                let connection = match status_of(provider) {
                                                    Some(status) if status.signed_in => {
                                                        let account = status
                                                            .account_label
                                                            .clone()
                                                            .unwrap_or_else(|| "this account".to_owned());
                                                        format!("Signed in as {account}")
                                                    }
                                                    Some(status) if status.has_api_key => {
                                                        "API key saved".to_owned()
                                                    }
                                                    _ => "Not connected".to_owned(),
                                                };
                                                match catalog
                                                    .state_of(provider)
                                                    .and_then(list_note)
                                                {
                                                    Some(listing) => format!("{connection} \u{b7} {listing}"),
                                                    None => connection,
                                                }
                                            }}
                                        </p>
                                        <div class="account-row">
                                            <label class="field">
                                                <span>{format!("{label} API key")}</span>
                                                <input
                                                    type="password"
                                                    autocomplete="off"
                                                    prop:value=move || key_input.get()
                                                    on:input=move |event| key_input.set(event_target_value(&event))
                                                />
                                            </label>
                                            <button
                                                type="button"
                                                class="button"
                                                on:click=move |_| {
                                                    let provider = provider_name.clone();
                                                    let key = key_input.get_untracked();
                                                    spawn_local(async move {
                                                        match ipc::credential_set(&provider, &key).await {
                                                            Ok(_) => {
                                                                key_input.set(String::new());
                                                                message.set(Some("API key saved.".to_owned()));
                                                                refresh();
                                                            }
                                                            Err(error) => message.set(Some(error.message)),
                                                        }
                                                    });
                                                }
                                            >
                                                "Save key"
                                            </button>
                                            <button
                                                type="button"
                                                class="button"
                                                on:click=move |_| {
                                                    let provider = remove_name.clone();
                                                    spawn_local(async move {
                                                        match ipc::credential_delete(&provider).await {
                                                            Ok(_) => {
                                                                message.set(Some("API key removed.".to_owned()));
                                                                refresh();
                                                            }
                                                            Err(error) => message.set(Some(error.message)),
                                                        }
                                                    });
                                                }
                                            >
                                                "Remove key"
                                            </button>
                                        </div>
                                        {signs_in.then(|| view! {
                                            <div class="account-row">
                                                <button
                                                    type="button"
                                                    class="button button-primary"
                                                    on:click=move |_| {
                                                        let provider = sign_in_name.clone();
                                                        spawn_local(async move {
                                                            match ipc::sign_in(&provider).await {
                                                                Ok(outcome) if outcome.signed_in() => {
                                                                    message.set(Some("Signed in.".to_owned()));
                                                                    refresh();
                                                                }
                                                                Ok(_) => message.set(Some("The sign-in did not finish.".to_owned())),
                                                                Err(error) => message.set(Some(error.message)),
                                                            }
                                                        });
                                                    }
                                                >
                                                    "Sign in with subscription"
                                                </button>
                                                <button
                                                    type="button"
                                                    class="button"
                                                    on:click=move |_| {
                                                        let provider = code_name.clone();
                                                        spawn_local(async move {
                                                            match ipc::sign_out(&provider).await {
                                                                Ok(_) => {
                                                                    message.set(Some("Signed out.".to_owned()));
                                                                    refresh();
                                                                }
                                                                Err(error) => message.set(Some(error.message)),
                                                            }
                                                        });
                                                    }
                                                >
                                                    "Sign out"
                                                </button>
                                            </div>
                                        })}
                                    </div>
                                    </fieldset>
                                    </details>
                                }
                            })
                            .collect_view()}
                        {move || provider_error.get().map(|text| view! { <p class="settings-message" role="status">{text}</p> })}
                        <ServiceList providers=providers catalog=catalog />
                </div>


                <div role="tabpanel" id="settings-panel-extensions" aria-labelledby="settings-tab-extensions" hidden=move || tab.get() != Tab::Extensions>
                    <fieldset class="settings-group">
                        <legend>"Connectors"</legend>
                        <p class="settings-note">"Add a documentation service to make its tools available on the next turn. Calls send their arguments to the listed service. You can disable or remove it below."</p>
                        {CONNECTORS.into_iter().map(|(id,name,url)|{
                            let added=move ||draft.with(|current|has_connector(&current.mcp_servers,id,url));
                            view!{
                                <div class="extension-row">
                                    <div><p class="account-name">{name}</p><p class="settings-note">{url}</p></div>
                                    <button class="button" type="button" disabled=added on:click=move |_|{
                                        if added(){return;}
                                        if draft.with_untracked(|current|current.mcp_servers.len()>=32){
                                            extension_error.set(Some("Remove a server before adding another connector.".into()));
                                            return;
                                        }
                                        draft.update(|current|current.mcp_servers.push(serde_json::json!({
                                            "id":id,"name":name,"transport":"http","enabled":true,"url":url,"timeout_ms":30000
                                        })));
                                        extension_error.set(None);
                                    }>{move ||if added(){"Added"}else{"Add connector"}}</button>
                                </div>
                            }
                        }).collect_view()}
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"MCP servers"</legend>
                        <p class="settings-note">
                            "Connect services that give Barry access to more tools."
                        </p>
                        {move || {
                            let view = extensions.get();
                            let rows = draft.get().mcp_servers;
                            if rows.is_empty() {
                                return match view {
                                    Some(data) if data.servers.is_empty() => view! { <p class="settings-note">"No servers configured."</p> }.into_any(),
                                    None if extension_error.get().is_none() => view! { <p role="status">"Loading servers…"</p> }.into_any(),
                                    _ => ().into_any(),
                                };
                            }
                            rows.iter()
                                .enumerate()
                                .map(|(index, server)| {
                                    let id = server
                                        .get("id")
                                        .and_then(serde_json::Value::as_str)
                                        .unwrap_or("server")
                                        .to_owned();
                                    let enabled = server
                                        .get("enabled")
                                        .and_then(serde_json::Value::as_bool)
                                        .unwrap_or(true);
                                    let status = view
                                        .as_ref()
                                        .and_then(|view| view.servers.iter().find(|status| status.id == id).cloned());
                                    let state = status
                                        .as_ref()
                                        .map_or_else(|| "Not synced yet".to_owned(), ipc::ServerView::state);
                                    let label = status
                                        .as_ref()
                                        .map_or_else(|| id.clone(), ipc::ServerView::label);
                                    view! {
                                        <div class="extension-row">
                                            <div>
                                                <p class="account-name">{label}</p>
                                                <p class="account-status" role="status">{state}</p>
                                            </div>
                                            <div class="account-row">
                                                <button
                                                    type="button"
                                                    class="button"
                                                    on:click=move |_| {
                                                        draft
                                                            .update(|current| {
                                                                if let Some(server) = current.mcp_servers.get_mut(index) {
                                                                    let enabled = server
                                                                        .get("enabled")
                                                                        .and_then(serde_json::Value::as_bool)
                                                                        .unwrap_or(true);
                                                                    server["enabled"] = serde_json::Value::Bool(!enabled);
                                                                }
                                                            });
                                                    }
                                                >
                                                    {if enabled { "Turn off" } else { "Turn on" }}
                                                </button>
                                                <button
                                                    type="button"
                                                    class="button"
                                                    on:click=move |_| {
                                                        draft.update(|current| {
                                                            current.mcp_servers.remove(index);
                                                        });
                                                        message.set(Some("Server removed.".to_owned()));
                                                    }
                                                >
                                                    "Remove"
                                                </button>
                                                {move || {
                                                    let Some(status) = extensions.get().as_ref().and_then(|view| {
                                                        view.servers.iter().find(|status| status.id == id).cloned()
                                                    }) else {
                                                        return ().into_any();
                                                    };
                                                    if !status.oauth {
                                                        return ().into_any();
                                                    }
                                                    let signed_in = status.oauth_signed_in;
                                                    let server_id = id.clone();
                                                    let label = if signed_in { "Sign out" } else { "Sign in with OAuth" };
                                                    view! {
                                                        <button
                                                            type="button"
                                                            class="button"
                                                            on:click=move |_| {
                                                                let server_id = server_id.clone();
                                                                extension_error.set(None);
                                                                if signed_in {
                                                                    spawn_local(async move {
                                                                        match ipc::mcp_oauth_sign_out(&server_id).await {
                                                                            Ok(_) => message.set(Some("MCP sign-in removed.".to_owned())),
                                                                            Err(error) => extension_error.set(Some(error.message)),
                                                                        }
                                                                        if let Ok(view) = ipc::extensions_get(None).await {
                                                                            extensions.set(Some(view));
                                                                        }
                                                                    });
                                                                } else {
                                                                    message.set(Some("Finish signing in in your browser…".to_owned()));
                                                                    spawn_local(async move {
                                                                        match ipc::mcp_oauth_sign_in(&server_id).await {
                                                                            Ok(_) => message.set(Some("MCP sign-in saved.".to_owned())),
                                                                            Err(error) => extension_error.set(Some(error.message)),
                                                                        }
                                                                        if let Ok(view) = ipc::extensions_get(None).await {
                                                                            extensions.set(Some(view));
                                                                        }
                                                                    });
                                                                }
                                                            }
                                                        >
                                                            {label}
                                                        </button>
                                                    }.into_any()
                                                }}
                                            </div>
                                        </div>
                                    }
                                })
                                .collect_view()
                                .into_any()
                        }}
                        {move || {
                            let Some(view) = extensions.get() else {
                                return ().into_any();
                            };
                            let configured: Vec<String> = draft
                                .get()
                                .mcp_servers
                                .iter()
                                .filter_map(|server| {
                                    server
                                        .get("id")
                                        .and_then(serde_json::Value::as_str)
                                        .map(str::to_owned)
                                })
                                .collect();
                            view.servers
                                .iter()
                                .filter(|server| !configured.contains(&server.id))
                                .map(|server| {
                                    view! {
                                        <div class="extension-row">
                                            <div>
                                                <p class="account-name">{format!("{} \u{b7} from a plugin", server.label())}</p>
                                                <p class="account-status" role="status">{server.state()}</p>
                                            </div>
                                        </div>
                                    }
                                })
                                .collect_view()
                                .into_any()
                        }}
                        <div class="account-row">
                            <label class="field">
                                <span>"Service name"</span>
                                <input
                                    type="text"
                                    autocomplete="off"
                                    placeholder="docs"
                                    prop:value=move || new_server_id.get()
                                    on:input=move |event| new_server_id.set(event_target_value(&event))
                                />
                            </label>                        <label class="field">
                                <span>"Connection type"</span>
                                <select on:change=move |event| new_server_http.set(event_target_value(&event) == "http")>
                                    <option value="stdio" selected=move || !new_server_http.get()>"Run a command"</option>
                                    <option value="http" selected=move || new_server_http.get()>"Web address"</option>
                                </select>
                            </label>
                        </div>
                        {move || {
                            if new_server_http.get() {
                                view! {
                                    <label class="field">
                                        <span>"Server URL"</span>
                                        <input
                                            type="text"
                                            autocomplete="off"
                                            placeholder="https://example.test/mcp"
                                            prop:value=move || new_server_url.get()
                                            on:input=move |event| new_server_url.set(event_target_value(&event))
                                        />
                                    </label>
                                    <label class="field field-inline">
                                        <input
                                            type="checkbox"
                                            prop:checked=move || new_server_oauth.get()
                                            on:change=move |event| new_server_oauth.set(event_target_checked(&event))
                                        />
                                        <span>"Sign in with OAuth in the browser"</span>
                                    </label>
                                    <p class="settings-note">
                                        "Turn this on when the server asks you to sign in with your account instead of an API key. You sign in after saving the settings."
                                    </p>
                                }
                                    .into_any()
                            } else {
                                view! {
                                    <div class="account-row">
                                        <label class="field">
                                            <span>"Command"</span>
                                            <input
                                                type="text"
                                                autocomplete="off"
                                                placeholder="npx"
                                                prop:value=move || new_server_command.get()
                                                on:input=move |event| new_server_command.set(event_target_value(&event))
                                            />
                                        </label>
                                        <label class="field">
                                            <span>"Arguments"</span>
                                            <input
                                                type="text"
                                                autocomplete="off"
                                                placeholder="-y @example/server"
                                                prop:value=move || new_server_args.get()
                                                on:input=move |event| new_server_args.set(event_target_value(&event))
                                            />
                                        </label>
                                    </div>
                                }
                                    .into_any()
                            }
                        }}
                        <div class="account-row">
                            <button
                                type="button"
                                class="button"
                                on:click=move |_| {
                                    let id = new_server_id.get_untracked().trim().to_ascii_lowercase();
                                    if id.is_empty() {
                                        extension_error.set(Some("Enter a service name.".to_owned()));
                                        return;
                                    }
                                    if !id
                                        .chars()
                                        .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-')
                                        || id.len() > 40
                                        || !id
                                            .chars()
                                            .next()
                                            .is_some_and(|first| {
                                                first.is_ascii_lowercase() || first.is_ascii_digit()
                                            })
                                    {
                                        extension_error.set(Some(
                                            "Use 1–40 lowercase letters, numbers or dashes. Start with a letter or number."
                                                .to_owned(),
                                        ));
                                        return;
                                    }
                                    let http = new_server_http.get_untracked();
                                    if http {
                                        if new_server_url.get_untracked().trim().is_empty() {
                                            extension_error.set(Some("Give the server a URL first.".to_owned()));
                                            return;
                                        }
                                    } else if new_server_command.get_untracked().trim().is_empty() {
                                        extension_error.set(Some("Give the server a command first.".to_owned()));
                                        return;
                                    }
                                    let mut server = serde_json::json!({
                                        "id": id,
                                        "enabled": true,
                                        "transport": if http { "http" } else { "stdio" },
                                        "timeout_ms": 30_000
                                    });
                                    if http {
                                        server["url"] = serde_json::Value::String(
                                            new_server_url.get_untracked().trim().to_owned(),
                                        );
                                        server["oauth"] = serde_json::Value::Bool(new_server_oauth.get_untracked());
                                    } else {
                                        server["command"] = serde_json::Value::String(
                                            new_server_command.get_untracked().trim().to_owned(),
                                        );
                                        server["args"] = serde_json::Value::Array(
                                            new_server_args
                                                .get_untracked()
                                                .split_whitespace()
                                                .map(|part| serde_json::Value::String(part.to_owned()))
                                                .collect(),
                                        );
                                    }
                                    draft.update(|current| current.mcp_servers.push(server));
                                    new_server_id.set(String::new());
                                    new_server_command.set(String::new());
                                    new_server_args.set(String::new());
                                    new_server_url.set(String::new());
                                    new_server_oauth.set(false);
                                    extension_error.set(None);
                                    message.set(Some(
                                        "Service added. Once your settings are saved, select Sync servers.".to_owned(),
                                    ));
                                }
                            >
                                "Add server"
                            </button>
                            <button
                                type="button"
                                class="button button-primary"
                                on:click=move |_| {
                                    spawn_local(async move {
                                        let result = ipc::mcp_sync().await;
                                        if tab.try_get_untracked().is_none() {
                                            return;
                                        }
                                        match result {
                                            Ok(_) => {
                                                refresh_extensions();
                                                extension_error.set(None);
                                                message.set(Some("Servers synced.".to_owned()));
                                            }
                                            Err(error) => extension_error.set(Some(error.message)),
                                        }
                                    });
                                }
                            >
                                "Sync servers"
                            </button>
                            <button
                                type="button"
                                class="button"
                                on:click=move |_| refresh_extensions()
                            >
                                "Refresh list"
                            </button>
                        </div>
                        {move || {
                            extension_error
                                .get()
                                .map(|text| view! { <p class="settings-message" role="status">{text}</p> })
                        }}
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Instruction files"</legend>
                        <p class="settings-note">
                            "Barry follows instructions found in your project and shared settings."
                        </p>
                        {move || {
                            let Some(view) = extensions.get() else {
                                return view! { <p class="settings-note">"Open this tab again after a project is open."</p> }.into_any();
                            };
                            if view.instructions.is_empty() {
                                return view! { <p class="settings-note">"No instruction files found."</p> }.into_any();
                            }
                            view.instructions
                                .iter()
                                .map(|file| {
                                    view! {
                                        <div class="extension-row">
                                            <p class="account-name">{file.label.clone()}</p>
                                            {file.truncated.then(|| view! { <p class="account-status">"Only part of this file could be read."</p> })}
                                        </div>
                                    }
                                })
                                .collect_view()
                                .into_any()
                        }}
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Skills"</legend>
                        <p class="settings-note">
                            "Skills help Barry handle specific kinds of work."
                        </p>
                        {move || {
                            let Some(view) = extensions.get() else {
                                return view! { <p class="settings-note">"No skill list yet."</p> }.into_any();
                            };
                            if view.skills.is_empty() {
                                return view! { <p class="settings-note">"No skills installed."</p> }.into_any();
                            }
                            view.skills
                                .iter()
                                .map(|skill| {
                                    let badge = if skill.official {
                                        "official"
                                    } else {
                                        ""
                                    };
                                    let source = skill.source.clone();
                                    view! {
                                        <div class="extension-row">
                                            <p class="account-name">
                                                {skill.name.clone()}
                                                {(!badge.is_empty())
                                                    .then(|| view! { <span class="account-status">{format!(" · {badge}")}</span> })}
                                            </p>
                                            <p class="account-status">
                                                {format!("{} · {}", skill.description, source)}
                                            </p>
                                        </div>
                                    }
                                })
                                .collect_view()
                                .into_any()
                        }}
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Plugins"</legend>
                        <p class="settings-note">
                            "Plugins add features and connections to Barry."
                        </p>
                        {move || {
                            let Some(view) = extensions.get() else {
                                return view! { <p class="settings-note">"No plugin list yet."</p> }.into_any();
                            };
                            if view.plugins.is_empty() {
                                return view! { <p class="settings-note">"No plugins are installed."</p> }.into_any();
                            }
                            view.plugins
                                .iter()
                                .map(|plugin| {
                                    let version = if plugin.version.is_empty() {
                                        String::new()
                                    } else {
                                        format!(" {}", plugin.version)
                                    };
                                    view! {
                                        <div class="extension-row">
                                            <p class="account-name">{format!("{}{version}", plugin.name)}</p>
                                            {plugin
                                                .problem
                                                .clone()
                                                .map(|problem| {
                                                    let _ = problem;
                                                    view! { <p class="settings-message" role="status">"Couldn't load this plugin."</p> }
                                                })}
                                        </div>
                                    }
                                })
                                .collect_view()
                                .into_any()
                        }}
                    </fieldset>
                </div>

                <div role="tabpanel" id="settings-panel-agents" aria-labelledby="settings-tab-agents" hidden=move || tab.get() != Tab::Agents>
                    <fieldset class="settings-group">
                        <legend>"Custom subagents"</legend>
                        <p class="settings-note">
                            "Drop a Markdown file into .barry/agents in the project or into the agents folder in the app data directory. Each file starts with a short header: name, description, role (researcher, architect, implementer, reviewer or tester), optional tools and optional model as provider/model. The delegate tool can then use that name."
                        </p>
                        {move || {
                            let list = custom_agents.get();
                            if list.is_empty() {
                                return view! { <p class="settings-note">"No custom subagents found."</p> }.into_any();
                            }
                            list.into_iter()
                                .map(|agent| {
                                    let tools = if agent.tools.is_empty() {
                                        "the role's tools".to_owned()
                                    } else {
                                        agent.tools.join(", ")
                                    };
                                    let model = agent.model.unwrap_or_else(|| "the role's model".to_owned());
                                    view! {
                                        <div class="extension-row">
                                            <div>
                                                <p class="account-name">{agent.name}</p>
                                                <p class="account-status" role="status">
                                                    {format!("{} · role {} · tools: {} · model: {}", agent.description, agent.role, tools, model)}
                                                </p>
                                            </div>
                                        </div>
                                    }
                                })
                                .collect_view()
                                .into_any()
                        }}
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Trio"</legend>
                        <p class="settings-note">
                            "Trio helps organize complex work into steps."
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().trio.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.trio.enabled = value);
                                }
                            />
                            <span>"Use Trio"</span>
                        </label>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().trio.collections.superpowers
                                prop:disabled=move || !draft.get().trio.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.trio.collections.superpowers = value);
                                }
                            />
                            <span>"superpowers"</span>
                        </label>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().trio.collections.gsd
                                prop:disabled=move || !draft.get().trio.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.trio.collections.gsd = value);
                                }
                            />
                            <span>"GSD"</span>
                        </label>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().trio.collections.ponytail
                                prop:disabled=move || !draft.get().trio.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.trio.collections.ponytail = value);
                                }
                            />
                            <span>"ponytail"</span>
                        </label>
                        <label class="field">
                            <span>"Automation level"</span>
                            <select
                                prop:value=move || draft.get().trio.automation_level
                                prop:disabled=move || !draft.get().trio.enabled
                                on:change=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| current.trio.automation_level = value);
                                }
                            >
                                <option value="suggest" selected=move || draft.get().trio.automation_level == "suggest">"Show the selected approach"</option>
                                <option value="auto" selected=move || draft.get().trio.automation_level == "auto">"Start without showing the approach"</option>
                            </select>
                        </label>
                        <p class="settings-note">
                            "To approve a completed phase, send ‘approve phase’. These settings don't change your permission choices."
                        </p>
                        <p class="settings-note" role="status">
                            {move || {
                                if !draft.get().trio.enabled {
                                    return "Trio is off.".to_owned();
                                }
                                if project_path().is_none() {
                                    return "Open a project to track its phase.".to_owned();
                                }
                                extensions.get().and_then(|view| view.trio_phase).map_or_else(
                                    || "No saved phase for this project.".to_owned(),
                                    |phase| format!("Current phase: {phase}"),
                                )
                            }}
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().trio.agents.enabled
                                prop:disabled=move || !draft.get().trio.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.trio.agents.enabled = value);
                                }
                            />
                            <span>"Use assistants for different roles"</span>
                        </label>
                        <p class="settings-note">
                            "Assistants use the chat model unless you choose another one."
                        </p>
                        <label class="field">
                            <span>"Assistant tools"</span>
                            <select
                                prop:value=move || draft.get().trio.agents.tool_access
                                prop:disabled=move || !draft.get().trio.enabled || !draft.get().trio.agents.enabled
                                on:change=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| current.trio.agents.tool_access = value);
                                }
                            >
                                <option value="role" selected=move || draft.get().trio.agents.tool_access == "role">"Follow each role"</option>
                                <option value="write" selected=move || draft.get().trio.agents.tool_access == "write">"Allow file changes and commands"</option>
                                <option value="read_only" selected=move || draft.get().trio.agents.tool_access == "read_only">"Read only"</option>
                            </select>
                        </label>
                        <p class="settings-note">
                            "Follow each role keeps researchers and reviewers read-only. Allow file changes lets every assistant edit files and run commands. Read only blocks edits for every assistant."
                        </p>
                        <div class="role-models">
                            <For each=move || ROLES key=|role| *role let:role>
                                <div class="field role-model">
                                    <span>{role_name(role)}</span>
                                    <select
                                        aria-label=format!("{} provider", role_name(role))
                                        prop:disabled=move || !draft.get().trio.enabled || !draft.get().trio.agents.enabled
                                        prop:value=move || role_provider(&draft.get(), role)
                                        on:change=move |event| {
                                            let value = event_target_value(&event);
                                            draft.update(|current| set_role_provider(current, role, value));
                                        }
                                    >
                                        <option value="" selected=move || role_provider(&draft.get(), role).is_empty()>
                                            "Inherit the chat model"
                                        </option>
                                        <For each=move || providers.get() key=|provider| provider.id.clone() let:provider>
                                            <option
                                                value=provider.id.clone()
                                                selected=move || role_provider(&draft.get(), role) == provider.id
                                            >
                                                {provider.name.clone()}
                                            </option>
                                        </For>
                                    </select>
                                    <select
                                        aria-label=format!("{} model", role_name(role))
                                        prop:disabled=move || {
                                            !draft.get().trio.enabled
                                                || !draft.get().trio.agents.enabled
                                                || role_provider(&draft.get(), role).is_empty()
                                        }
                                        prop:value=move || role_model(&draft.get(), role)
                                        on:change=move |event| {
                                            let value = event_target_value(&event);
                                            draft.update(|current| set_role_model(current, role, value));
                                        }
                                    >
                                        <option value="" selected=move || role_model(&draft.get(), role).is_empty()>
                                            "Choose a model"
                                        </option>
                                        <For
                                            each=move || {
                                                let provider = role_provider(&draft.get(), role);
                                                catalog
                                                    .models
                                                    .get()
                                                    .into_iter()
                                                    .filter(|model| model.provider == provider)
                                                    .collect::<Vec<_>>()
                                            }
                                            key=|model| model.id.clone()
                                            let:model
                                        >
                                            <option
                                                value=model.id.clone()
                                                selected=move || role_model(&draft.get(), role) == model.id
                                            >
                                                {model.label.clone()}
                                            </option>
                                        </For>
                                    </select>
                                </div>
                            </For>
                        </div>
                        <p class="settings-note" role="status">
                            {move || incomplete_roles(&draft.get())}
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().trio.learning_enabled
                                prop:disabled=move || !draft.get().trio.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.trio.learning_enabled = value);
                                }
                            />
                            <span>"Suggest notes for this project"</span>
                        </label>
                        <p class="settings-note">
                            "Review suggestions before Barry uses them in future conversations. Turning this off keeps your saved notes."
                        </p>
                        <div class="learnings">
                            <p class="settings-note" role="status">
                                {move || {
                                    if !draft.get().trio.enabled || !draft.get().trio.learning_enabled {
                                        return "Learning is off.".to_owned();
                                    }
                                    if project_path().is_none() {
                                        return "Open a project to review its learnings.".to_owned();
                                    }
                                    if let Some(error) = learning_error.get() {
                                        return error;
                                    }
                                    let pending = learnings.get().iter().filter(|record| record.status == "pending").count();
                                    format!("{pending} pending")
                                }}
                            </p>
                            <For
                                each=move || learnings.get()
                                key=|record| format!("{}-{}", record.id, record.status)
                                let:record
                            >
                                {
                                    let actions = (record.status == "pending")
                                        .then(|| {
                                            let accept = record.id.clone();
                                            let reject = record.id.clone();
                                            view! {
                                                <div class="learning-actions">
                                                    <button
                                                        type="button"
                                                        class="button"
                                                        on:click=move |_| decide_learning(&accept, "accepted")
                                                    >
                                                        "Accept"
                                                    </button>
                                                    <button
                                                        type="button"
                                                        class="button button-quiet"
                                                        on:click=move |_| decide_learning(&reject, "rejected")
                                                    >
                                                        "Reject"
                                                    </button>
                                                </div>
                                            }
                                        });
                                    view! {
                                        <div class="learning">
                                            <p class="learning-text">{record.text.clone()}</p>
                                            {(!record.steps.is_empty())
                                                .then(|| {
                                                    view! {
                                                        <ol class="learning-steps">
                                                            {record
                                                                .steps
                                                                .iter()
                                                                .map(|step| view! { <li>{step.clone()}</li> })
                                                                .collect_view()}
                                                        </ol>
                                                    }
                                                })}
                                            <p class="learning-meta">{match record.status.as_str() {
                                                "accepted" => "Accepted",
                                                "rejected" => "Rejected",
                                                _ => "Waiting for review",
                                            }}</p>
                                            <p class="learning-note">{record.evidence.clone()}</p>
                                            {actions}
                                        </div>
                                    }
                                }
                            </For>
                        </div>
                    </fieldset>
                </div>

                <div role="tabpanel" id="settings-panel-appearance" aria-labelledby="settings-tab-appearance" hidden=move || tab.get() != Tab::Appearance>
                    <fieldset class="settings-group">
                        <legend>"Appearance"</legend>
                        <label class="field">
                            <span>{move || format!("Text size: {:.0} percent", draft.get().font_scale * 100.0)}</span>
                            <input
                                type="range"
                                min="0.8"
                                max="1.6"
                                step="0.05"
                                prop:value=move || draft.get().font_scale.to_string()
                                on:input=move |event| {
                                    if let Ok(value) = event_target_value(&event).parse::<f32>() {
                                        draft.update(|current| current.font_scale = value);
                                        apply_font_scale(value);
                                    }
                                }
                            />
                        </label>
                        <label class="field field-inline">
                            <input type="checkbox"
                                prop:checked=move || draft.get().keep_powershell_collapsed
                                on:change=move |event| {
                                    let checked = event_target_checked(&event);
                                    draft.update(|current| current.keep_powershell_collapsed = checked);
                                }
                            />
                            <span>"Keep PowerShell panel collapsed by default"</span>
                        </label>
                        <p class="settings-note">"Open the panel manually with Show PowerShell. Command output and the Changes tab still update in the background."</p>
                        <label class="field">
                            <span>"Theme"</span>
                            <select
                                prop:value=move || draft.get().theme
                                on:change=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| current.theme = value);
                                }
                            >
                                {THEMES
                                    .into_iter()
                                    .map(|(value, label)| {
                                        view! { <option value=value selected=move || draft.get().theme == value>{label}</option> }
                                    })
                                    .collect_view()}
                            </select>
                        </label>
                    </fieldset>
                    <crate::components::view_settings::ViewSettings />
                </div>

                <div role="tabpanel" id="settings-panel-notifications" aria-labelledby="settings-tab-notifications" hidden=move || tab.get() != Tab::Notifications>
                    <fieldset class="settings-group">
                        <legend>"Windows notifications"</legend>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().notifications.enabled
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.notifications.enabled = value);
                                }
                            />
                            <span>"Show a Windows notification"</span>
                        </label>
                        <p class="settings-note">
                            "They appear in the corner of the screen and in the Windows action centre."
                        </p>
                        <div hidden=move || !draft.get().notifications.enabled>
                            <label class="field field-inline">
                                <input
                                    type="checkbox"
                                    prop:checked=move || draft.get().notifications.on_reply
                                    on:change=move |event| {
                                        let value = event_target_checked(&event);
                                        draft.update(|current| current.notifications.on_reply = value);
                                    }
                                />
                                <span>"When a reply is ready"</span>
                            </label>
                            <label class="field field-inline">
                                <input
                                    type="checkbox"
                                    prop:checked=move || draft.get().notifications.on_question
                                    on:change=move |event| {
                                        let value = event_target_checked(&event);
                                        draft.update(|current| current.notifications.on_question = value);
                                    }
                                />
                                <span>"When a question waits for an answer"</span>
                            </label>
                            <label class="field field-inline">
                                <input
                                    type="checkbox"
                                    prop:checked=move || draft.get().notifications.on_approval
                                    on:change=move |event| {
                                        let value = event_target_checked(&event);
                                        draft.update(|current| current.notifications.on_approval = value);
                                    }
                                />
                                <span>"When a permission is requested"</span>
                            </label>
                            <label class="field field-inline">
                                <input
                                    type="checkbox"
                                    prop:checked=move || draft.get().notifications.on_error
                                    on:change=move |event| {
                                        let value = event_target_checked(&event);
                                        draft.update(|current| current.notifications.on_error = value);
                                    }
                                />
                                <span>"When something fails"</span>
                            </label>
                            <label class="field field-inline">
                                <input
                                    type="checkbox"
                                    prop:checked=move || draft.get().notifications.only_when_unfocused
                                    on:change=move |event| {
                                        let value = event_target_checked(&event);
                                        draft.update(|current| current.notifications.only_when_unfocused = value);
                                    }
                                />
                                <span>"Only while another window is in front"</span>
                            </label>
                            <label class="field field-inline">
                                <input
                                    type="checkbox"
                                    prop:checked=move || draft.get().notifications.sound
                                    on:change=move |event| {
                                        let value = event_target_checked(&event);
                                        draft.update(|current| current.notifications.sound = value);
                                    }
                                />
                                <span>"Play the Windows sound"</span>
                            </label>
                            <label class="field field-inline">
                                <input
                                    type="checkbox"
                                    prop:checked=move || draft.get().notifications.preview
                                    on:change=move |event| {
                                        let value = event_target_checked(&event);
                                        draft.update(|current| current.notifications.preview = value);
                                    }
                                />
                                <span>"Show the start of the reply"</span>
                            </label>
                            <label class="field">
                                <span>
                                    {move || {
                                        let current = draft.get().notifications;
                                        if current.preview {
                                            format!("Text shown: {} characters", current.preview_chars)
                                        } else {
                                            "Text shown: only the title".to_owned()
                                        }
                                    }}
                                </span>
                                <input
                                    type="range"
                                    min="40"
                                    max="400"
                                    step="20"
                                    prop:value=move || draft.get().notifications.preview_chars.to_string()
                                    disabled=move || !draft.get().notifications.preview
                                    on:input=move |event| {
                                        if let Ok(value) = event_target_value(&event).parse::<u16>() {
                                            draft.update(|current| current.notifications.preview_chars = value);
                                        }
                                    }
                                />
                            </label>
                            <button
                                type="button"
                                class="button button-quiet"
                                on:click=move |_| {
                                    let current = draft.get_untracked().notifications;
                                    spawn_local(async move {
                                        let body = if current.preview {
                                            "This is how a reply looks in a notification.".to_owned()
                                        } else {
                                            String::new()
                                        };
                                        if let Err(error) = ipc::notify("Barry", &body, current.sound).await {
                                            message.set(Some(error.message));
                                        }
                                    });
                                }
                            >
                                "Send a test notification"
                            </button>
                            <p class="settings-note">
                                "If nothing appears, check the Windows notification settings for Barry."
                            </p>
                        </div>
                    </fieldset>
                    {phone_settings(draft, message)}
                </div>

                <div role="tabpanel" id="settings-panel-remote" aria-labelledby="settings-tab-remote" hidden=move || tab.get() != Tab::Remote>
                    <Show when=move || tab.get() == Tab::Remote>
                        <crate::components::remote::RemotePanel />
                    </Show>
                </div>
                <div role="tabpanel" id="settings-panel-logs" aria-labelledby="settings-tab-logs" hidden=move || tab.get() != Tab::Logs>
                    <fieldset class="settings-group">
                        <legend>"What Barry writes to the log"</legend>
                        <label class="field">
                            <span>"Detail level"</span>
                            <select
                                on:change=move |event| {
                                    let value = event_target_value(&event);
                                    draft.update(|current| current.logs.level = value);
                                }
                            >
                                {LOG_LEVELS
                                    .into_iter()
                                    .map(|(value, label)| {
                                        view! { <option value=value selected=move || draft.get().logs.level == value>{label}</option> }
                                    })
                                    .collect_view()}
                            </select>
                        </label>
                        <p class="settings-note">
                            {move || match draft.get().logs.level.as_str() {
                                "errors" => "Only things that went wrong badly enough to stop work.",
                                "warnings" => "Problems Barry worked around, plus errors.",
                                "normal" => "Start-up, every message turn and how it ended, plus problems.",
                                "everything" => "Adds very fine-grained traces from Barry and the libraries it uses. Files grow fast; use it only while reproducing a problem.",
                                _ => "Adds request timings, prompt changes and diagnostics for troubleshooting.",
                            }}
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().logs.tool_details
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.logs.tool_details = value);
                                }
                            />
                            <span>"Record tool calls and what they touched"</span>
                        </label>
                        <p class="settings-note">
                            "Includes file paths and short error summaries. Successful calls require Detailed or Everything. Commands and file contents are summarized by length."
                        </p>
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().logs.frontend
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.logs.frontend = value);
                                }
                            />
                            <span>"Record errors from the window itself"</span>
                        </label>
                        <p class="settings-note">
                            "Failed actions, crashes of the interface and script errors are sent to the log, so one file holds the whole story."
                        </p>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Size and number of files"</legend>
                        <label class="field">
                            <span>"Largest size of one log file (MB)"</span>
                            <input
                                type="number"
                                min="1"
                                max="100"
                                prop:value=move || draft.get().logs.max_file_mb.to_string()
                                on:input=move |event| {
                                    if let Ok(value) = event_target_value(&event).parse::<u32>() {
                                        draft.update(|current| current.logs.max_file_mb = value.clamp(1, 100));
                                    }
                                }
                            />
                        </label>
                        <label class="field">
                            <span>"Older log files to keep"</span>
                            <input
                                type="number"
                                min="1"
                                max="20"
                                prop:value=move || draft.get().logs.files_kept.to_string()
                                on:input=move |event| {
                                    if let Ok(value) = event_target_value(&event).parse::<u32>() {
                                        draft.update(|current| current.logs.files_kept = value.clamp(1, 20));
                                    }
                                }
                            />
                        </label>
                        <p class="settings-note">
                            {move || {
                                let logs = draft.get().logs;
                                format!(
                                    "When the current file reaches {} MB it becomes the newest older file, and the oldest one is deleted. The logs use at most about {} MB.",
                                    logs.max_file_mb,
                                    logs.max_file_mb * (logs.files_kept + 1)
                                )
                            }}
                        </p>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Log files"</legend>
                        <p class="settings-note">
                            {move || match log_info.get() {
                                Some(info) if info.files > 0 => format!(
                                    "{} file(s), {} in {}",
                                    info.files,
                                    log_size(info.bytes),
                                    info.directory
                                ),
                                Some(info) => format!("No log files yet in {}", info.directory),
                                None => "Looking for the log files".to_owned(),
                            }}
                        </p>
                        <div class="rewind-actions">
                            <button
                                type="button"
                                class="button"
                                on:click=move |_| {
                                    spawn_local(async move {
                                        if let Err(error) = ipc::log_open_folder().await {
                                            log_note.set(Some(error.message));
                                        }
                                    });
                                }
                            >
                                "Open the log folder"
                            </button>
                            <button
                                type="button"
                                class="button"
                                on:click=move |_| {
                                    spawn_local(async move {
                                        match ipc::logs_clear().await {
                                            Ok(count) => {
                                                log_note.set(Some(format!("Deleted {count} older log file(s). The current log is kept.")));
                                                refresh_logs();
                                            }
                                            Err(error) => log_note.set(Some(error.message)),
                                        }
                                    });
                                }
                            >
                                "Delete older log files"
                            </button>
                            <button type="button" class="button button-quiet" on:click=move |_| refresh_logs()>
                                "Refresh"
                            </button>
                        </div>
                        <Show when=move || log_note.get().is_some()>
                            <p class="settings-note" role="status">{move || log_note.get().unwrap_or_default()}</p>
                        </Show>
                        <p class="settings-note">
                            "Set the BARRY_LOG environment variable to errors, warn, info, debug or trace to override the detail level without opening Settings."
                        </p>
                    </fieldset>
                    <fieldset class="settings-group">
                        <legend>"Recent problems"</legend>
                        <Show
                            when=move || !log_entries.with(Vec::is_empty)
                            fallback=|| view! { <p class="settings-note">"No problems recorded recently."</p> }
                        >
                            <ul class="log-list">
                                <For each=move || log_entries.get() key=|entry| format!("{}{}", entry.time, entry.text) let:entry>
                                    <li class="log-entry">
                                        <span class="log-level" data-level=entry.level.clone()>{entry.level.clone()}</span>
                                        <time class="log-time">{entry.time.clone()}</time>
                                        <span class="log-text">{entry.text.clone()}</span>
                                    </li>
                                </For>
                            </ul>
                        </Show>
                    </fieldset>
                </div>
                <div role="tabpanel" id="settings-panel-about" aria-labelledby="settings-tab-about" hidden=move || tab.get() != Tab::About>
                    <section class="settings-group" aria-label="Data and about">
                        <h2 class="screen-title">"About Barry"</h2>
                        <p class="settings-note">"Your settings and conversations are saved on this computer."</p>
                    </section>
                    <section class="settings-group" aria-label="Updates">
                        <h2 class="screen-title">"Updates"</h2>
                        <UpdatePanel updates=updates />
                        <label class="field field-inline">
                            <input
                                type="checkbox"
                                prop:checked=move || draft.get().auto_check_updates
                                on:change=move |event| {
                                    let value = event_target_checked(&event);
                                    draft.update(|current| current.auto_check_updates = value);
                                }
                            />
                            <span>"Check for updates automatically"</span>
                        </label>
                        <p class="settings-note">
                            "Barry looks for a new version a few seconds after it starts. Nothing is installed until you say so."
                        </p>
                    </section>
                </div>

                    <div class="settings-actions">
                        {move || {
                            message
                                .get()
                                .map(|text| {
                                    view! { <p class="settings-message" role="status">{text}</p> }
                                })
                        }}
                        <p class="settings-note">
                            "Changes are saved automatically."
                        </p>
                    </div>
                </div>
                </div>
            </section>
        }
}

pub fn apply_font_scale(scale: f32) {
    if let Some(root) = leptos::prelude::document().document_element() {
        let percent = (scale.clamp(0.8, 1.6) * 100.0).round();
        let style = format!("font-size: {percent}%");
        if root.get_attribute("style").as_deref() != Some(style.as_str()) {
            let _ = root.set_attribute("style", &style);
        }
    }
}

fn persist(
    draft: RwSignal<ipc::Settings>,
    settings: RwSignal<Option<ipc::Settings>>,
    message: RwSignal<Option<String>>,
    saved: StoredValue<ipc::Settings>,
    in_flight: StoredValue<bool>,
    close_requested: RwSignal<bool>,
) {
    if in_flight.try_get_value() != Some(false) {
        return;
    }
    let Some(value) = draft.try_get_untracked() else {
        return;
    };
    if saved.try_get_value().as_ref() == Some(&value) {
        if close_requested.get_untracked() {
            spawn_local(async move {
                if let Err(error) = ipc::finish_close().await {
                    message.try_set(Some(error.message));
                    close_requested.try_set(false);
                }
            });
        }
        return;
    }
    in_flight.try_set_value(true);
    let baseline = saved.try_get_value();
    spawn_local(async move {
        let result = async {
            let base = ipc::settings_revision().await?;
            let current = ipc::settings_get().await?;
            if Some(&current) != baseline.as_ref() {
                return Ok((current, false));
            }
            match ipc::settings_set(&value, Some(base)).await {
                Err(error) if error.code == bh_types::ErrorCode::StoreBusy => {
                    ipc::settings_get().await.map(|current| (current, false))
                }
                result => result.map(|stored| (stored, true)),
            }
        }
        .await;
        match result {
            Ok((current, false)) => {
                if draft.try_get_untracked().as_ref() == Some(&value) {
                    saved.try_update_value(|last| last.clone_from(&current));
                    draft.try_set(current.clone());
                    settings.try_set(Some(current));
                    message.try_set(Some("Settings changed elsewhere. Review the current settings and retry your change.".to_owned()));
                } else {
                    message.try_set(Some("Settings changed elsewhere. Your edits are unsaved. Reopen settings to reload.".to_owned()));
                }
                in_flight.try_set_value(false);
                close_requested.try_set(false);
            }
            Ok((stored, true)) => {
                saved.try_update_value(|last| last.clone_from(&stored));
                apply_font_scale(stored.font_scale);
                if draft.try_get_untracked().as_ref() == Some(&value) && value != stored {
                    draft.try_set(stored.clone());
                }
                if settings.try_get_untracked().flatten().as_ref() != Some(&stored) {
                    settings.try_set(Some(stored));
                }
                in_flight.try_set_value(false);
                persist(draft, settings, message, saved, in_flight, close_requested);
            }
            Err(error) => {
                message.try_set(Some(error.message));
                in_flight.try_set_value(false);
                close_requested.try_set(false);
            }
        }
    });
}

#[component]
fn DictationPanel(draft: RwSignal<ipc::Settings>) -> impl IntoView {
    let devices = RwSignal::new(Vec::<(String, String)>::new());
    let status = RwSignal::new(String::new());
    let working = RwSignal::new(false);
    let installable = RwSignal::new(false);
    let installing = RwSignal::new(false);
    let latest = StoredValue::new(0_u32);
    let refresh = move |setup: bool| {
        if installing.get_untracked() {
            return;
        }
        working.set(true);
        installing.set(setup);
        latest.update_value(|n| *n = n.wrapping_add(1));
        let request = latest.get_value();
        let action = if setup {
            "setup"
        } else if ipc::remote_mode() {
            "status"
        } else {
            "devices"
        };
        let language = draft.with_untracked(|s| s.dictation.language.clone());
        status.set(
            if setup {
                "Downloading and verifying speech files…"
            } else {
                "Checking the model and microphones…"
            }
            .into(),
        );
        spawn_local(async move {
            let reply = ipc::workflow("", &format!("/voice {action} {language}")).await;
            if latest.try_get_value() != Some(request) {
                return;
            }
            working.set(false);
            installing.set(false);
            match reply {
                Ok(reply) => {
                    if !setup {
                        devices.set(reply.devices);
                    }
                    installable.set(reply.installable == Some(true));
                    status.set(reply.message.unwrap_or_default());
                }
                Err(e) => status.set(e.message),
            }
        });
    };
    refresh(false);
    view! {
        <fieldset class="settings-group">
            <legend>"Dictation"</legend>
            <p class="settings-note">"TinyASR recognizes most languages with a download of about 40 MB each. Whisper covers the others and downloads about 585 MB. Works on Windows x64. Speech is processed on the computer running Barry. Review the draft before sending it to your model."</p>
            <p role="status">{move||status.get()}</p>
            <Show when=move||installable.get()>
                <button type="button" class="button button-primary" disabled=move||working.get() on:click=move |_|refresh(true)>"Install speech files"</button>
            </Show>
            <Show when=ipc::remote_mode>
                <p class="settings-note">"Your browser asks for microphone access when you start dictation. Audio goes over HTTPS to the computer running Barry for local transcription. Choose your microphone in the browser’s site settings."</p>
                <button type="button" class="button button-quiet" disabled=move||working.get() on:click=move |_|refresh(false)>"Refresh model status"</button>
            </Show>
            <Show when=move || !ipc::remote_mode()>
            <label class="field"><span>"Microphone"</span>
                <select on:change=move|e|draft.update(|s|s.dictation.microphone=event_target_value(&e))>
                    <option value="" selected=move||draft.with(|s|s.dictation.microphone.is_empty())>"System default"</option>
                    {move||devices.get().into_iter().map(|(id,label)|{
                        let value=id.clone();
                        view!{<option value=id selected=move||draft.with(|s|s.dictation.microphone==value)>{label}</option>}
                    }).collect_view()}
                </select>
            </label>
            <button type="button" class="button button-quiet" disabled=move||working.get() on:click=move |_|refresh(false)>"Refresh microphones and model status"</button>
            </Show>
            <label class="field"><span>"Spoken language"</span>
                <select disabled=move||installing.get() on:change=move|e|{
                    draft.update(|s|s.dictation.language=event_target_value(&e));
                    refresh(false);
                }>
                    {bh_types::ipc::DICTATION_LANGUAGES.iter().map(|&(code,label)|view!{
                        <option value=code selected=move||draft.with(|s|s.dictation.language==code)>{label}</option>
                    }).collect_view()}
                </select>
            </label>
            <p class="settings-note">"Choose a language for short phrases. Automatic detection chooses among the installed languages."</p>
            <label class="field"><span>"Maximum recording time in seconds (5–120)"</span>
                <input type="number" min="5" max="120" prop:value=move||draft.with(|s|s.dictation.seconds.to_string()) on:change=move|e|{
                    if let Ok(n)=event_target_value(&e).parse::<u64>(){draft.update(|s|s.dictation.seconds=n.clamp(5,120));}
                }/>
            </label>
            <label><input type="checkbox" prop:checked=move||draft.with(|s|s.dictation.punctuation) on:change=move|e|draft.update(|s|s.dictation.punctuation=event_target_checked(&e))/>" Automatic punctuation"</label>
            <label><input type="checkbox" prop:checked=move||draft.with(|s|s.dictation.remove_fillers) on:change=move|e|draft.update(|s|s.dictation.remove_fillers=event_target_checked(&e))/>" Remove isolated hesitation sounds"</label>
            <label class="field"><span>"Names and vocabulary to recognize"</span>
                <textarea rows="3" maxlength="400" prop:value=move||draft.with(|s|s.dictation.vocabulary.clone()) on:input=move|e|draft.update(|s|s.dictation.vocabulary=event_target_value(&e))></textarea>
            </label>
            <label class="field"><span>"CPU threads (0 for automatic, up to 8)"</span>
                <input type="number" min="0" max="8" prop:value=move||draft.with(|s|s.dictation.threads.to_string()) on:change=move|e|{
                    if let Ok(n)=event_target_value(&e).parse::<u8>(){draft.update(|s|s.dictation.threads=n.min(8));}
                }/>
            </label>
            <label class="field"><span>"Beam size (1–8, higher values may improve accuracy but take longer)"</span>
                <input type="number" min="1" max="8" prop:value=move||draft.with(|s|s.dictation.beam.to_string()) on:change=move|e|{
                    if let Ok(n)=event_target_value(&e).parse::<u8>(){draft.update(|s|s.dictation.beam=n.clamp(1,8));}
                }/>
            </label>
            <button type="button" class="button button-quiet" disabled=move||installing.get() on:click=move |_|{
                draft.update(|s|s.dictation=bh_types::ipc::DictationSettings::default());
                refresh(false);
            }>"Reset dictation settings"</button>
        </fieldset>
    }
}
fn custom_rule(action: &str, tool: &str, target: &str) -> Result<String, &'static str> {
    let name = tool.trim();
    let pattern = target.trim();
    if name.is_empty()
        || name.len() > 128
        || name.starts_with('?')
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '*' | '?'))
    {
        return Err("Enter a valid tool name or tool name pattern.");
    }
    if pattern.len() > 1024 || pattern.contains(['\n', '\r']) {
        return Err("Use a single pattern up to 1,024 characters.");
    }
    let prefix = match action {
        "allow" => "",
        "ask" => "?",
        "deny" => "!",
        _ => return Err("Choose a rule action."),
    };
    if action == "allow" && name.contains(['*', '?']) {
        return Err("Use an exact tool name for an allow rule.");
    }
    Ok(if pattern.is_empty() {
        format!("{prefix}{name}")
    } else {
        format!("{prefix}{name}({pattern})")
    })
}

#[component]
fn CustomPermissions(draft: RwSignal<ipc::Settings>) -> impl IntoView {
    let action = RwSignal::new("allow".to_owned());
    let tool = RwSignal::new(String::new());
    let target = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    view! {
        <fieldset class="settings-group">
            <legend>"Custom permissions"</legend>
            <p class="settings-note">"Choose Custom in the conversation toolbar to use this list. Unlisted tools are blocked. Deny takes precedence over Ask, then Allow. Security checks and global restrictions still apply."</p>
            <label class="field"><span>"Action"</span>
                <select prop:value=move ||action.get() on:change=move |ev|action.set(event_target_value(&ev))>
                    <option value="allow">"Allow"</option>
                    <option value="ask">"Ask every time"</option>
                    <option value="deny">"Deny"</option>
                </select>
            </label>
            <label class="field"><span>"Tool name"</span>
                <input type="text" list="permission-tools" placeholder="run_shell" autocomplete="off" prop:value=move ||tool.get() on:input=move |ev|tool.set(event_target_value(&ev))/>
                <datalist id="permission-tools">
                    {["read_file","read_many_files","glob","grep","list_dir","tool_search","write_file","edit_file","multi_edit","apply_patch","ast_replace","run_shell","project_check","verify_completion","regression_check","git_status","git_diff","git_push","web_search","web_fetch","browser_open","delegate"].into_iter().map(|name|view!{<option value=name></option>}).collect_view()}
                </datalist>
            </label>
            <label class="field"><span>"Command, path or URL pattern (optional)"</span>
                <input type="text" placeholder="git status" autocomplete="off" prop:value=move ||target.get() on:input=move |ev|target.set(event_target_value(&ev))/>
            </label>
            <p class="settings-note">"A blank pattern covers the entire tool. Use * for any text or ? for one character. Prefer exact commands. Patterns match the supplied text and do not sandbox a process. A script can perform other actions."</p>
            <button type="button" class="button button-quiet" on:click=move |_|{
                match custom_rule(&action.get_untracked(),&tool.get_untracked(),&target.get_untracked()){
                    Ok(rule)=>{
                        draft.update(|s|{if !s.custom_tool_rules.contains(&rule){s.custom_tool_rules.push(rule);}});
                        error.set(None);
                        tool.set(String::new());
                        target.set(String::new());
                    },
                    Err(reason)=>error.set(Some(reason.into())),
                }
            }>"Add rule"</button>
            <div role="alert">{move ||error.get()}</div>
            <Show when=move ||draft.with(|s|s.custom_tool_rules.is_empty())><p>"No rules. Custom blocks all tools."</p></Show>
            <For each=move ||draft.get().custom_tool_rules key=|rule|rule.clone() let:rule>
                {let label=if let Some(body)=rule.strip_prefix('!'){format!("Deny {body}")}else if let Some(body)=rule.strip_prefix('?'){format!("Ask {body}")}else{format!("Allow {rule}")};
                 view!{<div class="permission-rule"><code>{label.clone()}</code><button type="button" class="button button-quiet" aria-label=format!("Remove {label}") on:click=move |_|draft.update(|s|s.custom_tool_rules.retain(|r|r!=&rule))>"Remove"</button></div>}}
            </For>
            <label><input type="checkbox" prop:checked=move ||draft.with(|s|!s.skip_full_access_warning) on:change=move |ev| { let hidden = event_target_checked(&ev); draft.update(|s| s.skip_full_access_warning = !hidden) }/>" Show a warning before enabling Full Access"</label>
        </fieldset>
    }
}

#[test]
fn custom_rules_encode_explicit_grants_and_refuse_extra_lines() {
    assert_eq!(
        custom_rule("allow", "run_shell", "git status").unwrap(),
        "run_shell(git status)"
    );
    assert_eq!(
        custom_rule("ask", "edit_file", "src/*").unwrap(),
        "?edit_file(src/*)"
    );
    assert_eq!(custom_rule("deny", "mcp__*", "").unwrap(), "!mcp__*");
    assert!(custom_rule("allow", "*", "").is_err());
    assert!(custom_rule("allow", "run_shell", "git status\nwrite_file").is_err());
}

fn compression_profile_changed(draft: RwSignal<ipc::Settings>, value: &str) {
    let Some(profile) = ipc::CompressionProfile::parse(value) else {
        return;
    };
    draft.update(|current| {
        let compaction = &mut current.compaction;
        compaction.profile = profile;
        match profile {
            ipc::CompressionProfile::Disabled => compaction.filter_commands = false,
            ipc::CompressionProfile::Conservative => {
                compaction.filter_commands = true;
                compaction.preview_bytes = compaction.preview_bytes.max(16_384);
            }
            ipc::CompressionProfile::Balanced => {
                compaction.filter_commands = true;
                compaction.preview_bytes = compaction.preview_bytes.max(8_192);
            }
            ipc::CompressionProfile::Aggressive | ipc::CompressionProfile::Maximum => {
                compaction.filter_commands = true;
            }
            ipc::CompressionProfile::Custom => {}
        }
    });
}

fn cheaper_models(models: &[ipc::ModelInfo], chosen: &str) -> Vec<String> {
    let mut list: Vec<String> = models
        .iter()
        .map(|model| format!("{}/{}", model.provider, model.id))
        .collect();
    if !chosen.is_empty() && !list.iter().any(|model| model == chosen) {
        list.insert(0, chosen.to_owned());
    }
    list
}

fn saver_toggle(
    draft: RwSignal<crate::ipc::Settings>,
    label: &'static str,
    field: fn(&mut crate::ipc::SaverSettings) -> &mut bool,
) -> impl IntoView {
    view! {
        <label class="field field-inline">
            <input
                type="checkbox"
                prop:checked=move || *field(&mut draft.get().saver)
                disabled=move || draft.with(|current| current.saver.model.is_empty())
                on:change=move |event| {
                    let on = event_target_checked(&event);
                    draft.update(|current| *field(&mut current.saver) = on);
                }
            />
            <span>{label}</span>
        </label>
    }
}

fn phone_settings(
    draft: RwSignal<crate::ipc::Settings>,
    message: RwSignal<Option<String>>,
) -> impl IntoView {
    let text = move |label: &'static str,
                     hint: &'static str,
                     field: fn(&mut crate::ipc::PhoneSettings) -> &mut String| {
        view! {
            <label class="field">
                <span>{label}</span>
                <input
                    type="text"
                    placeholder=hint
                    prop:value=move || field(&mut draft.get().phone).clone()
                    on:input=move |event| {
                        let value = event_target_value(&event);
                        draft.update(|current| *field(&mut current.phone) = value);
                    }
                />
            </label>
        }
    };
    view! {
        <fieldset class="settings-group">
            <legend>"On your phone"</legend>
            <label class="field field-inline">
                <input
                    type="checkbox"
                    prop:checked=move || draft.with(|current| current.phone.enabled)
                    on:change=move |event| {
                        let on = event_target_checked(&event);
                        draft.update(|current| current.phone.enabled = on);
                    }
                />
                <span>"Send notifications to my phone"</span>
            </label>
            <p class="settings-note">
                "Install the free ntfy app on your phone and subscribe to the topic below. Anyone who knows the topic can read the messages, so use a long random name. The message text goes through the server you enter."
            </p>
            <div hidden=move || draft.with(|current| !current.phone.enabled)>
                {text("Server", "https://ntfy.sh", |phone| &mut phone.server)}
                {text("Topic", "Create one, then add it in the app", |phone| &mut phone.topic)}
                <button
                    type="button"
                    class="button button-quiet"
                    on:click=move |_| {
                        spawn_local(async move {
                            match ipc::phone_topic().await {
                                Ok(topic) => draft.update(|current| current.phone.topic = topic),
                                Err(error) => message.set(Some(error.message)),
                            }
                        });
                    }
                >
                    "Create a random topic"
                </button>
                <button
                    type="button"
                    class="button button-quiet"
                    disabled=move || draft.with(|current| current.phone.topic.trim().is_empty())
                    on:click=move |_| {
                        let phone = draft.get_untracked().phone;
                        spawn_local(async move {
                            message.set(Some(match ipc::phone_test(&phone.server, &phone.topic).await {
                                Ok(()) => "Sent. It should appear on your phone in a few seconds.".to_owned(),
                                Err(error) => error.message,
                            }));
                        });
                    }
                >
                    "Send a test to my phone"
                </button>
            </div>
        </fieldset>
    }
}

fn budget_field(
    draft: RwSignal<crate::ipc::Settings>,
    label: &'static str,
    field: fn(&mut crate::ipc::BudgetSettings) -> &mut Option<f64>,
) -> impl IntoView {
    view! {
        <label class="field">
            <span>{label}</span>
            <input
                type="number"
                min="0.01"
                step="any"
                placeholder="No limit"
                prop:value=move || {
                    let mut budget = draft.get().budget;
                    field(&mut budget).map_or_default(|amount| amount.to_string())
                }
                on:change=move |event| {
                    let amount = event_target_value(&event)
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|amount| amount.is_finite() && *amount > 0.0);
                    draft.update(|current| *field(&mut current.budget) = amount);
                }
            />
        </label>
    }
}
