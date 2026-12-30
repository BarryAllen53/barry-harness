use std::{fmt::Write as _, path::PathBuf};

use bh_config::{RoleModel, Settings};
use bh_router::AgentRole;
use bh_types::{Effort, McpServerSpec, ToolSpec, ToolUseBlock, ipc::ToolPreview};
use serde_json::{Map, Value, json};

use super::{
    Agent, app_extensions,
    app_history::{self, Change, FileEdit},
    app_profiles, app_skills, excerpt, spec,
};
use crate::{
    app_control::{self, AppControl, ModelChoice},
    subagents::custom::{self, CustomAgent},
};

const ROLES: [&str; 5] = [
    "researcher",
    "architect",
    "implementer",
    "reviewer",
    "tester",
];
const THEMES: [&str; 4] = ["system", "light", "dark", "contrast"];
const PERMISSION_MODES: [&str; 4] = ["ask", "custom", "allow", "deny"];
const MAX_LISTED_MODELS: usize = 80;
const MAX_SUGGESTED_MODELS: usize = 12;
const UNAVAILABLE: &str = "Barry's settings can only be changed from a conversation in the Barry window. Tell the user to make this change there.";

const ORDINARY: bool = false;
const PROTECTED: bool = true;

const KEYS: &[(&str, bool, &str)] = &[
    (
        "model",
        ORDINARY,
        "default chat model as provider/model, used from the next message",
    ),
    (
        "effort",
        ORDINARY,
        "none, minimal, low, medium, high, xhigh or max",
    ),
    (
        "fallback_models",
        ORDINARY,
        "list of provider/model tried when the chosen model fails",
    ),
    (
        "saver.model",
        ORDINARY,
        "cheaper provider/model for the saver switches, or empty",
    ),
    (
        "saver.simpleQuestions",
        ORDINARY,
        "answer short simple questions with the cheaper model",
    ),
    (
        "saver.nearLimit",
        ORDINARY,
        "use the cheaper model once 80% of a spending limit is used",
    ),
    (
        "enabled_providers",
        ORDINARY,
        "list of provider ids that are switched on",
    ),
    (
        "disabled_providers",
        ORDINARY,
        "list of provider ids that are switched off",
    ),
    ("theme", ORDINARY, "system, light, dark or contrast"),
    ("font_scale", ORDINARY, "text size from 0.8 to 1.6"),
    ("keep_powershell_collapsed", ORDINARY, "true or false"),
    ("shell", ORDINARY, "auto, powershell, pwsh, cmd or bash"),
    ("plan_mode", ORDINARY, "read only until a plan is approved"),
    ("auto_format", ORDINARY, "format files after an edit"),
    (
        "auto_memory",
        ORDINARY,
        "remember things without being asked",
    ),
    ("auto_update", ORDINARY, "install updates without asking"),
    ("auto_check_updates", ORDINARY, "look for updates"),
    ("graphify_auto", ORDINARY, "keep the code graph fresh"),
    ("humanizer", ORDINARY, "natural writing style"),
    ("simple_replies", ORDINARY, "short and plain replies"),
    ("professional_coding", ORDINARY, "stricter coding standard"),
    (
        "compact_tokens",
        ORDINARY,
        "token cap before compaction, or null for none",
    ),
    ("compaction.auto", ORDINARY, "compact long conversations"),
    (
        "compaction.bufferPercent",
        ORDINARY,
        "1 to 99, share of the window kept free",
    ),
    (
        "compaction.keepTokens",
        ORDINARY,
        "2000 to 200000 recent tokens kept word for word",
    ),
    (
        "compaction.filterCommands",
        ORDINARY,
        "condense command output",
    ),
    (
        "compaction.indexResults",
        ORDINARY,
        "index tool results and preview large outputs",
    ),
    (
        "compaction.historyTree",
        ORDINARY,
        "browse earlier messages through expandable summaries",
    ),
    (
        "compaction.selectivePruning",
        ORDINARY,
        "allow selective tool summaries",
    ),
    (
        "compaction.batchPruning",
        ORDINARY,
        "clean up earlier turns in batches of four",
    ),
    (
        "compaction.previewBytes",
        ORDINARY,
        "2048 to 131072 bytes per preview",
    ),
    (
        "compaction.protectedTurns",
        ORDINARY,
        "1 to 32 recent turns protected from cleanup",
    ),
    (
        "compaction.profile",
        ORDINARY,
        "disabled, conservative, balanced, aggressive, maximum or custom",
    ),
    ("compaction.detectCommands", ORDINARY, "true or false"),
    ("compaction.nativeFilters", ORDINARY, "true or false"),
    ("compaction.genericFallback", ORDINARY, "true or false"),
    ("compaction.allowRecovery", ORDINARY, "true or false"),
    ("compaction.trackSavings", ORDINARY, "true or false"),
    ("compaction.compressGit", ORDINARY, "true or false"),
    ("compaction.compressBuild", ORDINARY, "true or false"),
    ("compaction.compressTests", ORDINARY, "true or false"),
    ("compaction.compressDiagnostics", ORDINARY, "true or false"),
    ("compaction.compressPackages", ORDINARY, "true or false"),
    ("compaction.compressSearch", ORDINARY, "true or false"),
    ("compaction.compressListings", ORDINARY, "true or false"),
    ("compaction.compressInfra", ORDINARY, "true or false"),
    ("compaction.compressLogs", ORDINARY, "true or false"),
    ("compaction.compressMcpText", ORDINARY, "true or false"),
    ("compaction.compressWebText", ORDINARY, "true or false"),
    (
        "web_search.provider",
        ORDINARY,
        "duckduckgo, bing, searx or disabled",
    ),
    ("web_search.maxResults", ORDINARY, "1 to 10"),
    ("notifications.enabled", ORDINARY, "true or false"),
    ("notifications.onReply", ORDINARY, "true or false"),
    ("notifications.onQuestion", ORDINARY, "true or false"),
    ("notifications.onError", ORDINARY, "true or false"),
    ("notifications.onApproval", ORDINARY, "true or false"),
    ("notifications.onlyWhenUnfocused", ORDINARY, "true or false"),
    ("notifications.sound", ORDINARY, "true or false"),
    ("notifications.preview", ORDINARY, "show the reply text"),
    ("notifications.previewChars", ORDINARY, "40 to 400"),
    ("cache.enabled", ORDINARY, "prompt caching"),
    ("cache.longTtl", ORDINARY, "true or false"),
    ("cache.extendedRetention", ORDINARY, "true or false"),
    ("cache.warmPrefix", ORDINARY, "true or false"),
    ("cache.storedContinuation", ORDINARY, "true or false"),
    ("cache.compatible", ORDINARY, "true or false"),
    ("idle_warming.enabled", ORDINARY, "true or false"),
    ("idle_warming.intervalMinutes", ORDINARY, "1 to 1440"),
    (
        "logs.level",
        ORDINARY,
        "errors, warnings, normal, detailed or everything",
    ),
    ("logs.maxFileMb", ORDINARY, "1 to 100"),
    ("logs.filesKept", ORDINARY, "1 to 20"),
    ("logs.toolDetails", ORDINARY, "true or false"),
    ("logs.frontend", ORDINARY, "true or false"),
    ("dictation.language", ORDINARY, "language code or auto"),
    (
        "dictation.microphone",
        ORDINARY,
        "device name, empty for default",
    ),
    ("dictation.seconds", ORDINARY, "longest recording"),
    ("dictation.threads", ORDINARY, "0 picks for you"),
    ("dictation.beam", ORDINARY, "search width"),
    ("dictation.punctuation", ORDINARY, "true or false"),
    ("dictation.removeFillers", ORDINARY, "true or false"),
    ("dictation.vocabulary", ORDINARY, "words to expect"),
    ("trio.enabled", ORDINARY, "guided workflow and child agents"),
    ("trio.automationLevel", ORDINARY, "suggest or auto"),
    ("trio.learningEnabled", ORDINARY, "true or false"),
    ("trio.collections.superpowers", ORDINARY, "true or false"),
    ("trio.collections.gsd", ORDINARY, "true or false"),
    ("trio.collections.ponytail", ORDINARY, "true or false"),
    ("trio.agents.enabled", ORDINARY, "allow child agents"),
    (
        "trio.agents.toolAccess",
        PROTECTED,
        "what child agents may do: role, write or read_only",
    ),
    (
        "system_prompt",
        PROTECTED,
        "standing instructions for every conversation",
    ),
    ("permission_mode", PROTECTED, "ask, custom, allow or deny"),
    ("tool_rules", PROTECTED, "list of tool(pattern) rules"),
    (
        "custom_tool_rules",
        PROTECTED,
        "list of rules for the custom mode",
    ),
    ("sandbox", PROTECTED, "off or restricted"),
    ("elevated_shell", PROTECTED, "run commands as administrator"),
    ("secret_scanning", PROTECTED, "hide secrets in tool output"),
    ("zero_data_retention", PROTECTED, "true or false"),
    (
        "automations_background",
        PROTECTED,
        "start with Windows and run schedules in the background",
    ),
    (
        "close_to_tray",
        ORDINARY,
        "keep running next to the clock when the window is closed",
    ),
    (
        "budget.conversationUsd",
        PROTECTED,
        "spending limit of one conversation in dollars, or null",
    ),
    (
        "budget.dayUsd",
        PROTECTED,
        "spending limit of 24 hours in dollars, or null",
    ),
    (
        "egress.blockPrivate",
        PROTECTED,
        "block private network addresses",
    ),
    ("egress.allowHosts", PROTECTED, "list of allowed hosts"),
    (
        "web_search.endpoint",
        PROTECTED,
        "address of your own search server",
    ),
];

const ELSEWHERE: &[(&str, &str)] = &[
    (
        "provider",
        "Change model instead, written as provider/model.",
    ),
    ("mcp_servers", "Use mcp_server_save or mcp_server_remove."),
    ("trio.agents.models", "Use agent_model_set."),
    ("automations", "Use the automation tools."),
    (
        "active_project",
        "Use session_move, or let the user pick the project in the window.",
    ),
    (
        "projects",
        "Only the user can add a folder, with Add project in the window.",
    ),
    (
        "project_rules",
        "Only the user can change this, with Own settings for this project under the message box.",
    ),
    (
        "phone",
        "Only the user can change this, in Settings > Notifications.",
    ),
    (
        "custom_providers",
        "Use provider_save or provider_remove. Only the user can enter a key, in Settings > Providers.",
    ),
    (
        "remote",
        "Only the user can change this, in Settings > Remote.",
    ),
    (
        "enterprise",
        "Only the user can change this, in Settings > Providers.",
    ),
    ("audit_log", "Only the user can change this, in Settings."),
    ("tool_hook", "Only the user can change this, in Settings."),
    (
        "skip_full_access_warning",
        "Only the user can change this, in Settings.",
    ),
    ("version", "This is not a setting."),
];

pub(super) type Route = Option<(String, String)>;

pub(super) enum Act {
    Report(String),
    Settings(Vec<(&'static str, Value)>),
    Routes(Vec<(String, Route)>),
    Change {
        change: Change,
        summary: String,
    },
    Undo {
        id: u64,
        title: String,
        act: Box<Act>,
    },
    SaveServer(Box<McpServerSpec>),
    RemoveServer(String),
    RemovePlugin {
        name: String,
        directory: PathBuf,
    },
}

pub(super) struct Plan {
    pub preview: ToolPreview,
    pub act: Act,
}

impl Plan {
    pub(super) fn report(title: &str, text: String) -> Self {
        Self {
            preview: ToolPreview {
                title: title.to_owned(),
                ..ToolPreview::default()
            },
            act: Act::Report(text),
        }
    }
}

pub(super) fn specs() -> Vec<ToolSpec> {
    let mut specs = vec![
        spec(
            "settings_read",
            "Read Barry's own settings: every key you can change, its current value and the accepted values. Filter with query. Call it before settings_update when you are not sure of a key.",
            r#"{"type":"object","properties":{"query":{"type":"string","description":"Part of a key or its description."}},"required":[],"additionalProperties":false}"#,
        ),
        spec(
            "settings_update",
            "Change Barry's own settings when the user asks, in any words, for a different default model, theme, reply style, notification, shell, permission mode or another preference. The change is saved and shown in the window at once. Security settings always ask the user first. Never edit settings.json yourself.",
            r#"{"type":"object","properties":{"changes":{"type":"object","description":"Setting key to new value, for example {\"theme\":\"dark\",\"notifications.sound\":false,\"model\":\"openai/gpt-5\"}. Lists replace the whole list."}},"required":["changes"],"additionalProperties":false}"#,
        ),
        spec(
            "model_search",
            "List the models the user can use right now as provider/model. Use it when a requested model name is unclear.",
            r#"{"type":"object","properties":{"query":{"type":"string","description":"Part of a model or provider name."}},"required":[],"additionalProperties":false}"#,
        ),
        spec(
            "agent_model_set",
            "Save which model a child agent uses from now on. Use it when the user wants to set, change or reset the model of a role or custom agent. For one run only, pass model to delegate instead.",
            r#"{"type":"object","properties":{"agent":{"type":"string","minLength":1,"description":"researcher, architect, implementer, reviewer, tester, a custom agent name, or all for every built-in role."},"model":{"type":"string","minLength":1,"description":"provider/model, a model name, or default to follow the chat model."}},"required":["agent","model"],"additionalProperties":false}"#,
        ),
        spec(
            "agent_save",
            "Create a custom child agent or change an existing one. Omitted fields of an existing agent stay as they are. The agent can be started with delegate right away. Do not write agent files by hand.",
            r#"{"type":"object","properties":{"name":{"type":"string","minLength":1,"description":"Lowercase letters, digits and dashes."},"description":{"type":"string","description":"One line saying when to use it. Required for a new agent."},"instructions":{"type":"string","description":"Standing instructions. Required for a new agent."},"model":{"type":"string","description":"provider/model, a model name, or default."},"role":{"type":"string","enum":["researcher","architect","implementer","reviewer","tester"],"description":"Built-in role it is based on. Defaults to implementer."},"tools":{"type":"array","items":{"type":"string"},"description":"Tool names it may use. Omit for every tool of its role."},"steps":{"type":"integer","minimum":1,"maximum":1000},"scope":{"type":"string","enum":["project","global"],"description":"Where a new agent is saved. Defaults to global, for every project."}},"required":["name"],"additionalProperties":false}"#,
        ),
        spec(
            "agent_delete",
            "Remove a custom child agent. Its file is moved to a removed folder beside it.",
            r#"{"type":"object","properties":{"name":{"type":"string","minLength":1}},"required":["name"],"additionalProperties":false}"#,
        ),
        spec(
            "mcp_server_save",
            "Connect an MCP server to Barry, or change, turn on or turn off one that is already there. Use this whenever the user asks to add, connect, install or set up an MCP server. It is saved in Barry's settings, started at once, and its tools can be called in this same turn. Never create a plugin or edit settings.json for this. Give command and args for a local server, or url for a remote one. Take them from the server's own documentation or mcp_registry_search. Omitted fields of an existing server stay as they are.",
            r#"{"type":"object","properties":{"id":{"type":"string","minLength":1,"description":"Short name such as github or playwright."},"command":{"type":"string","description":"Program to start, for example npx."},"args":{"type":"array","items":{"type":"string"},"description":"Program arguments, for example [\"-y\",\"@playwright/mcp@latest\"]."},"env":{"type":"object","additionalProperties":{"type":"string"},"description":"Environment variables. Prefer ${NAME} to read a variable of this computer over a secret in plain text. An empty value removes one."},"url":{"type":"string","description":"Address of a remote server."},"headers":{"type":"object","additionalProperties":{"type":"string"},"description":"HTTP headers. An empty value removes one."},"oauth":{"type":"boolean","description":"The remote server needs a browser sign-in."},"enabled":{"type":"boolean"},"timeout_ms":{"type":"integer","minimum":1000,"maximum":600000}},"required":["id"],"additionalProperties":false}"#,
        ),
        spec(
            "mcp_server_remove",
            "Disconnect an MCP server and delete it from Barry's settings. To keep it but switch it off, use mcp_server_save with enabled false.",
            r#"{"type":"object","properties":{"id":{"type":"string","minLength":1}},"required":["id"],"additionalProperties":false}"#,
        ),
        spec(
            "plugin_remove",
            "Uninstall a plugin by name. Its folder is moved to a removed folder in Barry's data folder.",
            r#"{"type":"object","properties":{"name":{"type":"string","minLength":1}},"required":["name"],"additionalProperties":false}"#,
        ),
    ];
    specs.extend(app_skills::specs());
    specs.extend(app_profiles::specs());
    specs.extend(app_history::specs());
    specs
}

pub(super) fn known(name: &str) -> bool {
    matches!(
        name,
        "settings_read"
            | "settings_update"
            | "model_search"
            | "agent_model_set"
            | "agent_save"
            | "agent_delete"
            | "mcp_server_save"
            | "mcp_server_remove"
            | "plugin_remove"
    ) || app_skills::NAMES.contains(&name)
        || app_profiles::NAMES.contains(&name)
        || app_history::NAMES.contains(&name)
}

pub(super) fn reads_only(name: &str) -> bool {
    matches!(
        name,
        "settings_read"
            | "model_search"
            | "skill_inspect"
            | "instructions_read"
            | "command_list"
            | "profile_list"
            | "provider_list"
            | "change_history"
    )
}

pub(super) fn changes_servers(name: &str) -> bool {
    matches!(
        name,
        "mcp_server_save" | "mcp_server_remove" | "plugin_install" | "plugin_remove"
    )
}

pub(super) fn must_confirm(call: &ToolUseBlock) -> bool {
    if matches!(
        call.name.as_str(),
        "mcp_server_save"
            | "plugin_install"
            | "agent_save"
            | "skill_save"
            | "instructions_save"
            | "command_save"
            | "profile_apply"
            | "provider_save"
            | "change_undo"
    ) {
        return true;
    }
    if call.name != "settings_update" {
        return false;
    }
    let args: Value = serde_json::from_str(call.arguments.as_str()).unwrap_or_default();
    args["changes"].as_object().is_none_or(|changes| {
        changes
            .keys()
            .any(|key| !find_key(key).is_ok_and(|(_, protected, _)| !protected))
    })
}

pub(super) fn control<'a>(agent: &Agent<'a>) -> Result<&'a dyn AppControl, String> {
    agent
        .run
        .and_then(|run| run.app.as_deref())
        .ok_or_else(|| UNAVAILABLE.to_owned())
}

pub(super) fn text(args: &Value, key: &str) -> Option<String> {
    args[key]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

pub(super) fn required(args: &Value, key: &str) -> Result<String, String> {
    text(args, key).ok_or_else(|| format!("Give {key}."))
}

pub(super) async fn plan(agent: &Agent<'_>, call: &ToolUseBlock) -> Result<Plan, String> {
    let app = control(agent)?;
    let args: Value =
        serde_json::from_str(call.arguments.as_str()).map_err(|error| error.to_string())?;
    match call.name.as_str() {
        "settings_read" => Ok(Plan::report(
            "Read Barry's settings",
            describe(&app.settings()?, args["query"].as_str().unwrap_or_default()),
        )),
        "settings_update" => plan_settings(app, &args).await,
        "model_search" => {
            let models = app.models().await?;
            Ok(Plan::report(
                "List available models",
                list_models(
                    &models,
                    &app.settings()?,
                    args["query"].as_str().unwrap_or_default(),
                ),
            ))
        }
        "agent_model_set" => plan_route(agent, app, &args).await,
        "agent_save" => plan_agent(agent, app, &args).await,
        "agent_delete" => {
            let name = required(&args, "name")?;
            let (path, _) = custom::locate(agent.project, &name)
                .ok_or_else(|| format!("There is no custom agent named {name}."))?;
            let folder = path
                .parent()
                .ok_or("The folder is not available.")?
                .join("removed");
            app_history::plan_removal(agent, path, &folder, &format!("agent {name}"))
        }
        "mcp_server_save" => app_extensions::plan_save(agent, &app.settings()?, &args),
        "mcp_server_remove" => {
            app_extensions::plan_remove(agent, &app.settings()?, &required(&args, "id")?)
        }
        "plugin_remove" => app_extensions::plan_plugin_removal(agent, &required(&args, "name")?),
        "change_history" => app_history::plan_history(agent, &args),
        "change_undo" => app_history::plan_undo(agent, app, &args),
        name if app_profiles::NAMES.contains(&name) => {
            app_profiles::plan(agent, app, name, &args).await
        }
        name if app_skills::NAMES.contains(&name) => app_skills::plan(agent, name, &args),
        _ => Err("Unknown operation.".to_owned()),
    }
}

pub(super) async fn apply(agent: &Agent<'_>, act: Act) -> Result<String, String> {
    let app = control(agent)?;
    let (act, undo) = match act {
        Act::Undo { id, title, act } => (*act, Some((id, title))),
        act => (act, None),
    };
    let undo_of = undo.as_ref().map(|(id, _)| *id);
    let title = |usual: &str| {
        undo.as_ref()
            .map_or_else(|| usual.to_owned(), |(_, title)| title.clone())
    };
    let outcome = match act {
        Act::Undo { .. } => Err("One change can be undone at a time.".to_owned()),
        Act::Report(text) => Ok(text),
        Act::Settings(changes) => {
            let saved = app_control::change(app, |settings| {
                *settings = edited(settings, &changes)?;
                Ok(())
            })?;
            let values = changes
                .iter()
                .map(|(key, _)| {
                    (
                        (*key).to_owned(),
                        shown(&saved.before, key),
                        shown(&saved.after, key),
                    )
                })
                .collect();
            let keys: Vec<&str> = changes.iter().map(|(key, _)| *key).collect();
            app_history::note(
                agent,
                &title(&format!("Change settings: {}", keys.join(", "))),
                &Change::Settings { values },
                undo_of,
            );
            Ok(format!(
                "Saved. {}\nThe window already shows it, and it applies from the next message.",
                difference(&saved.before, &saved.after, &changes)
            ))
        }
        Act::Routes(models) => {
            let saved = app_control::change(app, |settings| {
                for (role, target) in &models {
                    set_role(settings, role, target.clone());
                }
                Ok(())
            })?;
            let listed: Vec<String> = models
                .iter()
                .map(|(role, target)| format!("{role} now uses {}", target_name(target.as_ref())))
                .collect();
            let models = models
                .into_iter()
                .map(|(role, target)| {
                    let before = role_model(&saved.before, &role);
                    (role, before, target)
                })
                .collect();
            app_history::note(
                agent,
                &title("Change the model of child agents"),
                &Change::Routes { models },
                undo_of,
            );
            Ok(format!(
                "Saved. {}. The next delegate call uses it.",
                listed.join(", ")
            ))
        }
        Act::Change { change, summary } => {
            app_history::apply(agent, app, &change, &title(&summary), undo_of)?;
            Ok(summary)
        }
        Act::SaveServer(server) => app_extensions::save_server(agent, app, *server).await,
        Act::RemoveServer(id) => app_extensions::remove_server(agent, app, &id).await,
        Act::RemovePlugin { name, directory } => {
            app_extensions::remove_plugin(agent, app, &name, &directory).await
        }
    };
    let done = outcome?;
    if let Some(id) = undo_of
        && let Err(error) = app_history::mark_undone(agent, id)
    {
        return Ok(format!("{done} {error}"));
    }
    Ok(done)
}

fn set_role(settings: &mut Settings, role: &str, target: Route) {
    let models = &mut settings.trio.agents.models;
    match target {
        Some((provider, model)) => {
            models.insert(role.to_owned(), RoleModel { provider, model });
        }
        None => {
            models.remove(role);
        }
    }
}

fn role_model(settings: &Settings, role: &str) -> Route {
    let route = settings.trio.agents.models.get(role)?;
    Some((route.provider.clone(), route.model.clone()))
}

pub(super) fn set_aside(
    path: &std::path::Path,
    folder: Option<PathBuf>,
) -> Result<PathBuf, String> {
    let folder = folder.ok_or("The folder is not available.")?;
    std::fs::create_dir_all(&folder)
        .map_err(|error| format!("{} cannot be created: {error}", folder.display()))?;
    let target = app_history::free_place(path, &folder)?;
    std::fs::rename(path, &target)
        .map_err(|error| format!("{} cannot be moved: {error}", path.display()))?;
    Ok(target)
}

fn folded(value: &str) -> String {
    value
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

fn find_key(raw: &str) -> Result<(&'static str, bool, &'static str), String> {
    let wanted = folded(raw);
    if let Some(entry) = KEYS.iter().find(|entry| folded(entry.0) == wanted) {
        return Ok(*entry);
    }
    if let Some((_, hint)) = ELSEWHERE.iter().find(|(key, _)| {
        let key = folded(key);
        wanted == key
            || raw.trim().split('.').next().map(folded).as_deref() == Some(key.as_str())
            || key.len() > 12 && wanted.starts_with(&key)
    }) {
        return Err(format!("{raw} cannot be changed here. {hint}"));
    }
    let near: Vec<&str> = KEYS
        .iter()
        .map(|entry| entry.0)
        .filter(|key| {
            let key = folded(key);
            wanted.len() >= 4 && (key.contains(&wanted) || wanted.contains(&key))
        })
        .take(8)
        .collect();
    Err(if near.is_empty() {
        format!("{raw} is not a setting. Read the keys with settings_read.")
    } else {
        format!("{raw} is not a setting. Did you mean {}?", near.join(", "))
    })
}

fn value_at<'a>(settings: &'a Value, key: &str) -> &'a Value {
    key.split('.').fold(settings, |value, part| &value[part])
}

fn shown(settings: &Settings, key: &str) -> Value {
    if key == "model" {
        return json!(format!("{}/{}", settings.provider, settings.model));
    }
    let all = serde_json::to_value(settings).unwrap_or_default();
    match value_at(&all, key) {
        Value::Null if LISTS.contains(&key) => json!([]),
        Value::Number(number) if key == "font_scale" => {
            json!((number.as_f64().unwrap_or(1.0) * 100.0).round() / 100.0)
        }
        value => value.clone(),
    }
}

const LISTS: [&str; 4] = [
    "fallback_models",
    "enabled_providers",
    "tool_rules",
    "custom_tool_rules",
];

pub(super) fn value_of(settings: &Settings, raw: &str) -> Result<(String, Value), String> {
    let (key, _, _) = find_key(raw)?;
    Ok((key.to_owned(), shown(settings, key)))
}

fn describe(settings: &Settings, query: &str) -> String {
    let words: Vec<String> = query.split_whitespace().map(folded).collect();
    let mut out = String::new();
    for (key, protected, about) in KEYS {
        let line = folded(&format!("{key} {about}"));
        if !words.iter().all(|word| line.contains(word.as_str())) {
            continue;
        }
        let _ = writeln!(
            out,
            "{key} = {} ({about}{})",
            excerpt(&shown(settings, key).to_string(), 400),
            if *protected {
                "; always asks the user"
            } else {
                ""
            }
        );
    }
    if out.is_empty() {
        out.push_str("No setting matches. Call settings_read without a query for the full list.\n");
    }
    out.push_str("MCP servers: mcp_connection. Child agents and their models: agent_manage. Skills: skill_manage. Rules and AGENTS.md: instructions. Saved sets of settings: settings_profile. Provider addresses: model_provider. Undo a change: app_history. Projects, provider keys, remote access and sign-in rules are changed by the user in the window.");
    out
}

fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => left
            .as_f64()
            .zip(right.as_f64())
            .is_some_and(|(left, right)| (left - right).abs() < 0.001),
        _ => left == right,
    }
}

fn coerced(current: &Value, wanted: Value) -> Value {
    match (&wanted, current) {
        (Value::String(text), Value::Bool(_) | Value::Number(_)) => {
            match serde_json::from_str::<Value>(text.trim()) {
                Ok(parsed) if parsed.is_boolean() || parsed.is_number() => parsed,
                _ => wanted,
            }
        }
        (Value::String(text), Value::Array(_)) => json!([text]),
        _ => wanted,
    }
}

fn check_choice(key: &str, value: &Value) -> Result<(), String> {
    let text = value.as_str().unwrap_or_default();
    let valid = match key {
        "effort" => Effort::from_name(text).is_some(),
        "theme" => THEMES.contains(&text),
        "permission_mode" => PERMISSION_MODES.contains(&text),
        "compaction.profile" => bh_config::CompressionProfile::parse(text).is_some(),
        _ => return Ok(()),
    };
    if valid {
        return Ok(());
    }
    let about = KEYS
        .iter()
        .find(|entry| entry.0 == key)
        .map_or("", |entry| entry.2);
    Err(format!("{key} accepts {about}."))
}

fn edited(settings: &Settings, changes: &[(&'static str, Value)]) -> Result<Settings, String> {
    let mut all = serde_json::to_value(settings).map_err(|error| error.to_string())?;
    for (key, value) in changes {
        check_choice(key, value)?;
        if *key == "model" {
            let (provider, model) = value
                .as_str()
                .and_then(bh_config::fallback_target)
                .ok_or("Write the model as provider/model.")?;
            all["provider"] = json!(provider);
            all["model"] = json!(model);
            continue;
        }
        if *key != "compaction.profile"
            && key.starts_with("compaction.")
            && !changes
                .iter()
                .any(|(other, _)| *other == "compaction.profile")
        {
            all["compaction"]["profile"] = json!("custom");
        }
        let mut place = &mut all;
        for part in key.split('.') {
            place = &mut place[part];
        }
        *place = value.clone();
    }
    let next: Settings = serde_json::from_value(all)
        .map_err(|error| format!("A value has the wrong type: {error}."))?;
    let next = next.sanitized();
    for (key, value) in changes {
        let stored = shown(&next, key);
        if !same(&stored, value) {
            let about = KEYS
                .iter()
                .find(|entry| entry.0 == *key)
                .map_or("", |entry| entry.2);
            return Err(format!(
                "{key} does not accept {value}. Expected: {about}. The closest accepted value is {stored}. Nothing was saved."
            ));
        }
    }
    Ok(next)
}

fn difference(before: &Settings, after: &Settings, changes: &[(&'static str, Value)]) -> String {
    changes
        .iter()
        .map(|(key, _)| {
            format!(
                "{key}: {} → {}",
                excerpt(&shown(before, key).to_string(), 600),
                excerpt(&shown(after, key).to_string(), 600)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) async fn plan_settings(app: &dyn AppControl, args: &Value) -> Result<Plan, String> {
    let wanted = args["changes"]
        .as_object()
        .filter(|changes| !changes.is_empty())
        .ok_or("Give changes as an object of setting keys and values.")?;
    let settings = app.settings()?;
    let mut changes: Vec<(&'static str, Value)> = Vec::new();
    let mut guarded = false;
    for (raw, value) in wanted {
        let (key, protected, _) = find_key(raw)?;
        guarded |= protected;
        let mut value = coerced(&shown(&settings, key), value.clone());
        if key == "model" {
            let name = value.as_str().ok_or("Write the model as provider/model.")?;
            let (provider, model) = resolve_model(app, name).await?;
            value = json!(format!("{provider}/{model}"));
        }
        if changes.iter().any(|(known, _)| *known == key) {
            return Err(format!("{key} is given twice."));
        }
        changes.push((key, value));
    }
    settings_plan(&settings, changes, guarded)
}

fn settings_plan(
    settings: &Settings,
    changes: Vec<(&'static str, Value)>,
    guarded: bool,
) -> Result<Plan, String> {
    let next = edited(settings, &changes)?;
    let mut note = difference(settings, &next, &changes);
    if guarded {
        note.push_str("\nThis changes how Barry protects this computer or what it may do without asking. Allow it only if you asked for it.");
    }
    Ok(Plan {
        preview: ToolPreview {
            title: "Change Barry's settings".to_owned(),
            note: Some(note),
            ..ToolPreview::default()
        },
        act: Act::Settings(changes),
    })
}

const CHANGED_SINCE: &str = "This changed since, so it cannot be undone automatically.";

pub(super) fn undo_settings(
    app: &dyn AppControl,
    values: Vec<(String, Value, Value)>,
) -> Result<Plan, String> {
    let settings = app.settings()?;
    let mut changes = Vec::new();
    let mut guarded = false;
    for (raw, before, after) in values {
        let (key, protected, _) = find_key(&raw)?;
        guarded |= protected;
        if !same(&shown(&settings, key), &after) {
            return Err(format!("{CHANGED_SINCE} See {key}."));
        }
        changes.push((key, before));
    }
    settings_plan(&settings, changes, guarded)
}

pub(super) fn undo_routes(
    app: &dyn AppControl,
    models: Vec<(String, Route, Route)>,
) -> Result<Plan, String> {
    let settings = app.settings()?;
    let mut note = Vec::new();
    let mut targets = Vec::new();
    for (role, before, after) in models {
        if role_model(&settings, &role) != after {
            return Err(format!("{CHANGED_SINCE} See {role}."));
        }
        note.push(format!(
            "{role}: {} → {}",
            target_name(after.as_ref()),
            target_name(before.as_ref())
        ));
        targets.push((role, before));
    }
    Ok(Plan {
        preview: ToolPreview {
            note: Some(note.join("\n")),
            ..ToolPreview::default()
        },
        act: Act::Routes(targets),
    })
}

pub(crate) async fn resolve_model(
    app: &dyn AppControl,
    raw: &str,
) -> Result<(String, String), String> {
    let models = app.models().await?;
    pick_model(&models, &app.settings()?, raw)
}

fn pick_model(
    models: &[ModelChoice],
    settings: &Settings,
    raw: &str,
) -> Result<(String, String), String> {
    let raw = raw.trim();
    let taken = |choice: &ModelChoice| (choice.provider.clone(), choice.id.clone());
    let prefix = raw
        .split_once('/')
        .map(|(provider, rest)| (provider.trim(), rest.trim()));
    if let Some((provider, _)) = prefix
        && settings.disabled_providers.iter().any(|id| id == provider)
    {
        return Err(format!(
            "The provider {provider} is switched off. Turn it on with settings_update first if the user wants it."
        ));
    }
    let usable: Vec<&ModelChoice> = models
        .iter()
        .filter(|choice| !settings.disabled_providers.contains(&choice.provider))
        .collect();
    if let Some(choice) = usable
        .iter()
        .find(|choice| prefix == Some((choice.provider.as_str(), choice.id.as_str())))
    {
        return Ok(taken(choice));
    }
    let named = prefix.filter(|(provider, _)| {
        settings.defines_provider(provider) || usable.iter().any(|c| c.provider == *provider)
    });
    if let Some((provider, model)) = named
        && !model.is_empty()
        && !usable.iter().any(|choice| choice.provider == provider)
    {
        return Ok((provider.to_owned(), model.to_owned()));
    }
    let wanted = folded(named.map_or(raw, |(_, model)| model));
    if wanted.is_empty() {
        return Err("Give a model name.".to_owned());
    }
    let pool: Vec<&ModelChoice> = usable
        .into_iter()
        .filter(|choice| named.is_none_or(|(provider, _)| choice.provider == provider))
        .collect();
    let exact: Vec<&ModelChoice> = pool
        .iter()
        .copied()
        .filter(|choice| {
            let short = choice.id.rsplit('/').next().unwrap_or(&choice.id);
            [choice.id.as_str(), choice.label.as_str(), short]
                .iter()
                .any(|name| folded(name) == wanted)
        })
        .collect();
    let close: Vec<&ModelChoice> = if exact.is_empty() {
        pool.iter()
            .copied()
            .filter(|choice| {
                folded(&choice.id).contains(&wanted) || folded(&choice.label).contains(&wanted)
            })
            .collect()
    } else {
        exact
    };
    if let [only] = close.as_slice() {
        return Ok(taken(only));
    }
    let own: Vec<&&ModelChoice> = close
        .iter()
        .filter(|choice| choice.provider == settings.provider)
        .collect();
    if let [only] = own.as_slice() {
        return Ok(taken(only));
    }
    let listing = |list: &[&ModelChoice]| {
        list.iter()
            .take(MAX_SUGGESTED_MODELS)
            .map(|choice| format!("{}/{}", choice.provider, choice.id))
            .collect::<Vec<_>>()
            .join(", ")
    };
    Err(if close.is_empty() {
        format!(
            "No available model matches {raw}. Find the exact name with model_search. Some that are available: {}.",
            listing(&pool)
        )
    } else {
        format!(
            "Several models match {raw}: {}. Use the one the user means, written as provider/model.",
            listing(&close)
        )
    })
}

fn list_models(models: &[ModelChoice], settings: &Settings, query: &str) -> String {
    let words: Vec<String> = query.split_whitespace().map(folded).collect();
    let found: Vec<&ModelChoice> = models
        .iter()
        .filter(|choice| {
            let line = folded(&format!(
                "{} {} {}",
                choice.provider, choice.id, choice.label
            ));
            words.iter().all(|word| line.contains(word.as_str()))
        })
        .collect();
    let mut out = format!("Chat model: {}/{}\n", settings.provider, settings.model);
    for choice in found.iter().take(MAX_LISTED_MODELS) {
        let _ = writeln!(out, "{}/{} ({})", choice.provider, choice.id, choice.label);
    }
    if found.is_empty() {
        out.push_str("No available model matches.");
    } else if found.len() > MAX_LISTED_MODELS {
        let _ = write!(
            out,
            "{} more. Narrow the query.",
            found.len() - MAX_LISTED_MODELS
        );
    }
    out
}

pub(super) fn target_name(target: Option<&(String, String)>) -> String {
    target.map_or_else(
        || "the chat model".to_owned(),
        |(provider, model)| format!("{provider}/{model}"),
    )
}

async fn wanted_model(app: &dyn AppControl, raw: &str) -> Result<Option<(String, String)>, String> {
    if raw.eq_ignore_ascii_case("default") {
        return Ok(None);
    }
    resolve_model(app, raw).await.map(Some)
}

async fn plan_route(agent: &Agent<'_>, app: &dyn AppControl, args: &Value) -> Result<Plan, String> {
    let name = required(args, "agent")?.to_ascii_lowercase();
    let target = wanted_model(app, &required(args, "model")?).await?;
    let roles: Vec<String> = if name == "all" {
        ROLES.iter().map(|role| (*role).to_owned()).collect()
    } else if ROLES.contains(&name.as_str()) {
        vec![name.clone()]
    } else {
        let (path, mut custom) = custom::locate(agent.project, &name).ok_or_else(|| {
            format!(
                "There is no agent named {name}. Built-in roles are {}. Create a custom one with agent_save.",
                ROLES.join(", ")
            )
        })?;
        let before = target_name(route_of(&custom).as_ref());
        set_route(&mut custom, target.clone());
        let after = target_name(target.as_ref());
        return write_plan(
            path,
            &custom,
            format!("Use {after} for the agent {name}"),
            format!("Model: {before} → {after}"),
            format!("Saved. {name} now uses {after}. The next delegate call uses it."),
        );
    };
    let settings = app.settings()?;
    let note = roles
        .iter()
        .map(|role| {
            let before = role_model(&settings, role);
            format!(
                "{role}: {} → {}",
                target_name(before.as_ref()),
                target_name(target.as_ref())
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(Plan {
        preview: ToolPreview {
            title: "Change the model of child agents".to_owned(),
            note: Some(note),
            ..ToolPreview::default()
        },
        act: Act::Routes(
            roles
                .into_iter()
                .map(|role| (role, target.clone()))
                .collect(),
        ),
    })
}

fn route_of(agent: &CustomAgent) -> Option<(String, String)> {
    agent.model.as_ref().map(|model| {
        (
            agent.provider.clone().unwrap_or_else(|| "chat".to_owned()),
            model.clone(),
        )
    })
}

fn set_route(agent: &mut CustomAgent, target: Option<(String, String)>) {
    let (provider, model) = target.unzip();
    agent.provider = provider;
    agent.model = model;
}

fn write_plan(
    path: PathBuf,
    agent: &CustomAgent,
    title: String,
    note: String,
    summary: String,
) -> Result<Plan, String> {
    let text = custom::render(agent)?;
    Ok(Plan {
        preview: ToolPreview {
            title,
            path: Some(path.display().to_string()),
            note: Some(note),
            ..ToolPreview::default()
        },
        act: Act::Change {
            change: Change::Files {
                edits: vec![FileEdit {
                    before: app_history::current(&path)?,
                    path,
                    after: Some(text),
                }],
                source: None,
                created: None,
            },
            summary,
        },
    })
}

async fn plan_agent(agent: &Agent<'_>, app: &dyn AppControl, args: &Value) -> Result<Plan, String> {
    let name = required(args, "name")?.to_ascii_lowercase();
    if ROLES.contains(&name.as_str()) || name == "all" {
        return Err(format!(
            "{name} is a built-in name. Change its model with agent_model_set, or pick another name."
        ));
    }
    let existing = custom::locate(agent.project, &name);
    let new = existing.is_none();
    let (path, mut custom) = if let Some(found) = existing {
        found
    } else {
        let folder = if args["scope"] == "project" {
            custom::project_folder(agent.project.ok_or("Open a project first.")?)
        } else {
            custom::global_folder().ok_or("The global agents folder is not available.")?
        };
        (
            folder.join(format!("{name}.md")),
            CustomAgent {
                name: name.clone(),
                description: required(args, "description")?,
                prompt: required(args, "instructions")?,
                tools: None,
                provider: None,
                model: None,
                base: AgentRole::Implementer,
                steps: None,
            },
        )
    };
    if let Some(description) = text(args, "description") {
        custom.description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    if let Some(instructions) = text(args, "instructions") {
        custom.prompt = instructions;
    }
    if let Some(role) = text(args, "role") {
        custom.base =
            AgentRole::parse(&role).ok_or_else(|| format!("{role} is not a built-in role."))?;
    }
    if let Some(model) = text(args, "model") {
        set_route(&mut custom, wanted_model(app, &model).await?);
    }
    if let Some(steps) = args["steps"].as_u64() {
        custom.steps = usize::try_from(steps).ok();
    }
    if let Some(tools) = args["tools"].as_array() {
        let names: Vec<String> = tools
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let catalog = super::tools_for(true);
        let unknown: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|name| *name != "skill" && !catalog.iter().any(|tool| tool.name == *name))
            .collect();
        if !unknown.is_empty() {
            return Err(format!(
                "These are not tool names: {}. Use the original operation IDs shown in brackets, such as read_file or git_status.",
                unknown.join(", ")
            ));
        }
        custom.tools = Some(names);
    }
    let route = target_name(route_of(&custom).as_ref());
    let note = format!(
        "{}\nRole: {}. Model: {route}. Tools: {}.",
        custom.description,
        custom.base.name(),
        custom
            .tools
            .as_ref()
            .map_or_else(|| "all of its role".to_owned(), |tools| tools.join(", "))
    );
    let title = format!("{} the agent {name}", if new { "Create" } else { "Change" });
    let summary = format!(
        "Saved the agent {name} in {}. It uses {route}. Start it with delegate and role {name}.",
        path.display()
    );
    let mut plan = write_plan(path, &custom, title, note, summary)?;
    plan.preview.command = Some(custom.prompt);
    Ok(plan)
}

pub(super) fn routes(agent: &Agent<'_>) -> Result<String, String> {
    let run = agent.run.ok_or("Delegation unavailable.")?;
    let runtime = run.delegates.as_ref().ok_or("Delegation unavailable.")?;
    let settings = match &run.app {
        Some(app) => app.settings()?,
        None => runtime.settings.clone(),
    };
    let mut rows = Vec::new();
    for role in ROLES {
        let target = settings.trio.agents.target(role)?;
        let (provider, model) = target.map_or((&settings.provider, &settings.model), |route| {
            (&route.provider, &route.model)
        });
        rows.push(json!({
            "agent": role, "provider": provider, "model": model,
            "effort": settings.effort, "set": target.is_some(),
        }));
    }
    for custom in custom::discover(agent.project) {
        let mut row = Map::new();
        row.insert("agent".to_owned(), json!(custom.name));
        row.insert("base".to_owned(), json!(custom.base.name()));
        row.insert("description".to_owned(), json!(custom.description));
        row.insert("set".to_owned(), json!(custom.model.is_some()));
        if let Some(model) = custom.model {
            row.insert("model".to_owned(), json!(model));
        }
        if let Some(provider) = custom.provider {
            row.insert("provider".to_owned(), json!(provider));
        }
        rows.push(Value::Object(row));
    }
    Ok(Value::Array(rows).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_control::testing::{Memory, models};

    fn call(changes: &str) -> ToolUseBlock {
        ToolUseBlock {
            call_id: bh_types::ToolCallId::new("call".to_owned()),
            name: "settings_update".to_owned(),
            arguments: bh_types::JsonText::new(format!("{{\"changes\":{changes}}}")).unwrap(),
            provider_item_id: None,
        }
    }

    fn leaves(prefix: &str, value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(fields) if !fields.is_empty() => {
                for (key, value) in fields {
                    let path = if prefix.is_empty() {
                        key.clone()
                    } else {
                        format!("{prefix}.{key}")
                    };
                    if ELSEWHERE.iter().any(|(other, _)| *other == path) {
                        continue;
                    }
                    leaves(&path, value, out);
                }
            }
            _ => out.push(prefix.to_owned()),
        }
    }

    #[test]
    fn every_setting_can_be_changed_or_has_a_reason() {
        let settings = Settings {
            compact_tokens: Some(50_000),
            budget: bh_config::BudgetSettings {
                conversation_usd: Some(1.0),
                day_usd: Some(5.0),
            },
            ..Settings::default()
        };
        let all = serde_json::to_value(settings).unwrap();
        let mut found = Vec::new();
        leaves("", &all, &mut found);
        let missing: Vec<&String> = found
            .iter()
            .filter(|path| !KEYS.iter().any(|entry| entry.0 == path.as_str()))
            .collect();
        assert!(missing.is_empty(), "{missing:?}");
        for (key, _, _) in KEYS {
            assert!(
                LISTS.contains(key) || found.iter().any(|path| path == key),
                "{key} is not a setting"
            );
        }
    }

    #[test]
    fn current_values_can_be_written_back() {
        let settings = Settings::default();
        for (key, _, _) in KEYS {
            if *key == "model" {
                continue;
            }
            let changes = vec![(*key, shown(&settings, key))];
            edited(&settings, &changes).unwrap_or_else(|error| panic!("{key}: {error}"));
        }
    }

    #[test]
    fn refused_values_name_the_accepted_ones() {
        let settings = Settings::default();
        for (key, value) in [
            ("theme", json!("purple")),
            ("effort", json!("extreme")),
            ("permission_mode", json!("root")),
            ("font_scale", json!(9)),
            ("shell", json!("fish")),
            ("plan_mode", json!("maybe")),
        ] {
            assert!(edited(&settings, &[(key, value)]).is_err(), "{key}");
        }
        assert!(find_key("remote.enabled").unwrap_err().contains("Remote"));
        assert!(
            find_key("mcp_servers")
                .unwrap_err()
                .contains("mcp_server_save")
        );
        assert!(
            find_key("sound")
                .unwrap_err()
                .contains("notifications.sound")
        );
        assert_eq!(find_key("Font Scale").unwrap().0, "font_scale");
    }

    #[test]
    fn safety_settings_always_need_a_card() {
        assert!(must_confirm(&call(r#"{"permission_mode":"allow"}"#)));
        assert!(must_confirm(&call(
            r#"{"theme":"dark","Tool Rules":["read_file"]}"#
        )));
        assert!(!must_confirm(&call(r#"{"theme":"dark"}"#)));
        assert!(must_confirm(&call(r#"{"theme":"dark","unknown":1}"#)));
        for arguments in ["{}", "[]", r#"{"changes":"theme"}"#, r#"{"changes":null}"#] {
            let broken = ToolUseBlock {
                arguments: bh_types::JsonText::new(arguments.to_owned()).unwrap(),
                ..call("{}")
            };
            assert!(must_confirm(&broken), "{arguments}");
        }
        for name in [
            "agent_save",
            "plugin_install",
            "mcp_server_save",
            "skill_save",
            "instructions_save",
            "command_save",
            "profile_apply",
            "provider_save",
            "change_undo",
        ] {
            let named = ToolUseBlock {
                name: name.to_owned(),
                ..call("{}")
            };
            assert!(must_confirm(&named), "{name}");
        }
    }

    #[tokio::test]
    async fn a_change_survives_a_concurrent_save() {
        let app = Memory::default();
        app.conflicts.store(1, std::sync::atomic::Ordering::SeqCst);
        let args =
            json!({"changes": {"theme": "dark", "model": "gpt 5 mini", "plan_mode": "true"}});
        let plan = plan_settings(&app, &args).await.unwrap();
        let Act::Settings(changes) = plan.act else {
            panic!("not a settings change")
        };
        app_control::change(&app, |settings| {
            *settings = edited(settings, &changes)?;
            Ok(())
        })
        .unwrap();
        let settings = app.settings().unwrap();
        assert_eq!(settings.theme, "dark");
        assert_eq!(
            (settings.provider.as_str(), settings.model.as_str()),
            ("openai", "gpt-5-mini")
        );
        assert!(settings.plan_mode);
        assert!(!settings.humanizer);
    }

    #[test]
    fn model_names_are_resolved_without_guessing() {
        let mut settings = Settings {
            provider: "anthropic".to_owned(),
            ..Settings::default()
        };
        let pick = |settings: &Settings, raw: &str| {
            pick_model(&models(), settings, raw).map(|(provider, id)| format!("{provider}/{id}"))
        };
        assert_eq!(pick(&settings, "openai/gpt-5").unwrap(), "openai/gpt-5");
        assert_eq!(pick(&settings, "GPT-5").unwrap(), "openai/gpt-5");
        assert_eq!(
            pick(&settings, "opus").unwrap(),
            "anthropic/claude-opus-5-6"
        );
        assert_eq!(
            pick(&settings, "Haiku 5.5").unwrap(),
            "anthropic/claude-haiku-5-5"
        );
        assert!(pick(&settings, "shared").unwrap_err().contains("Several"));
        assert!(
            pick(&settings, "llama")
                .unwrap_err()
                .contains("No available")
        );
        assert!(pick(&settings, "openai/llama").is_err());
        settings.provider = "gemini".to_owned();
        assert_eq!(pick(&settings, "shared").unwrap(), "gemini/shared");
        settings.disabled_providers = vec!["openai".to_owned()];
        assert!(
            pick(&settings, "openai/gpt-5")
                .unwrap_err()
                .contains("switched off")
        );
        assert!(pick(&settings, "gpt-5").is_err());
    }
}
