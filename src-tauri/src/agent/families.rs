use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write as _,
};

use bh_types::{JsonText, ToolOrigin, ToolSpec, ToolUseBlock};
use serde_json::{Value, json};

const ROUTES: &[(&str, &str, &str)] = &[
    ("agent_manage", "cancel", "agent_cancel"),
    ("agent_manage", "delete", "agent_delete"),
    ("agent_manage", "list", "agent_list"),
    ("agent_manage", "models", "list_agent_models"),
    ("agent_manage", "result", "agent_result"),
    ("agent_manage", "save", "agent_save"),
    ("agent_manage", "set_model", "agent_model_set"),
    ("app_history", "list", "change_history"),
    ("app_history", "undo", "change_undo"),
    ("app_settings", "models", "model_search"),
    ("app_settings", "read", "settings_read"),
    ("app_settings", "update", "settings_update"),
    ("audio_capture", "record_system", "audio_record_system"),
    ("audio_capture", "transcribe", "audio_transcribe"),
    ("audio_inspect", "analyze", "audio_analyze"),
    ("audio_inspect", "compare", "audio_compare"),
    ("audio_inspect", "metadata", "audio_metadata"),
    ("audio_transform", "convert", "audio_convert"),
    ("audio_transform", "normalize", "audio_normalize"),
    ("audio_transform", "trim", "audio_trim"),
    ("automation", "create", "automation_create"),
    ("automation", "delete", "automation_delete"),
    ("automation", "list", "automation_list"),
    ("automation", "update", "automation_update"),
    ("benchmark", "compare", "benchmark_compare"),
    ("benchmark", "run", "benchmark_run"),
    ("browser_inspect", "read", "browser_read"),
    ("browser_inspect", "screenshot", "browser_screenshot"),
    ("browser_interact", "click", "browser_click"),
    ("browser_interact", "evaluate", "browser_evaluate"),
    ("browser_interact", "fill", "browser_fill"),
    ("browser_session", "attach", "browser_attach"),
    ("browser_session", "open", "browser_open"),
    ("checkpoint", "create", "checkpoint_create"),
    ("checkpoint", "diff", "checkpoint_diff"),
    ("checkpoint", "list", "checkpoint_list"),
    ("checkpoint", "restore_file", "checkpoint_restore_file"),
    ("code_analysis", "affected_tests", "affected_tests"),
    ("code_analysis", "change_impact", "change_impact"),
    ("code_analysis", "dead_code_scan", "dead_code_scan"),
    ("code_analysis", "dependency_graph", "dependency_graph"),
    (
        "code_analysis",
        "duplicate_code_scan",
        "duplicate_code_scan",
    ),
    ("code_analysis", "repo_map", "repo_map"),
    ("code_metrics", "coverage_diff", "coverage_diff"),
    ("code_metrics", "diagnostics_diff", "diagnostics_diff"),
    ("code_review", "api_contract_check", "api_contract_check"),
    ("code_review", "regression_check", "regression_check"),
    ("code_review", "review_changes", "review_changes"),
    ("code_review", "verify_completion", "verify_completion"),
    ("code_review", "verify_findings", "verify_findings"),
    ("code_search", "codebase", "codebase_search"),
    ("code_search", "semantic", "semantic_search"),
    ("code_search", "similar", "find_similar_code"),
    ("code_trace", "data_flow", "trace_data_flow"),
    ("code_trace", "execution", "trace_execution"),
    ("computer_access", "accessibility", "computer_accessibility"),
    ("computer_access", "speech_viewer", "computer_speech_viewer"),
    ("computer_access", "tab_order", "computer_tab_order"),
    ("computer_input", "click", "computer_click"),
    ("computer_input", "focus", "computer_focus"),
    ("computer_input", "key", "computer_key"),
    ("computer_input", "scroll", "computer_scroll"),
    ("computer_input", "type", "computer_type"),
    ("computer_input", "wait", "computer_wait"),
    ("computer_inspect", "read", "computer_read"),
    ("computer_inspect", "screenshot", "screenshot"),
    ("computer_inspect", "windows", "computer_windows"),
    ("conversation", "read", "conversation_read"),
    ("conversation", "search", "conversation_search"),
    ("delivery", "onboarding", "share_onboarding_guide"),
    ("delivery", "publish", "artifact_publish"),
    ("delivery", "save", "send_user_file"),
    ("directory", "list", "list_dir"),
    ("directory", "tree", "tree"),
    ("file_inspect", "compare", "file_compare"),
    ("file_inspect", "hash", "file_hash"),
    ("file_inspect", "info", "file_info"),
    ("file_inspect", "json", "json_read"),
    ("game", "build_bgt", "bgt_compile"),
    ("game", "build_nvgt", "nvgt_compile"),
    ("game", "launch", "game_launch"),
    ("game", "run_nvgt", "nvgt_run"),
    ("git_changes", "diff", "git_diff"),
    ("git_changes", "stat", "git_diff_stat"),
    ("git_inspect", "blame", "git_blame"),
    ("git_inspect", "branches", "git_branches"),
    ("git_inspect", "log", "git_log"),
    ("git_inspect", "remote", "git_remote"),
    ("git_inspect", "show", "git_show"),
    ("git_inspect", "stash_list", "git_stash_list"),
    ("git_inspect", "status", "git_status"),
    ("git_inspect", "tags", "git_tags"),
    ("git_inspect", "worktrees", "git_worktrees"),
    ("git_sync", "fetch", "git_fetch"),
    ("git_sync", "pull", "git_pull"),
    ("git_sync", "push", "git_push"),
    ("git_workspace", "checkout", "git_checkout"),
    ("git_workspace", "init", "git_init"),
    ("git_workspace", "stash", "git_stash"),
    ("git_worktree", "create", "git_worktree_create"),
    ("git_worktree", "diff", "git_worktree_diff"),
    ("git_worktree", "enter", "worktree_enter"),
    ("git_worktree", "exit", "worktree_exit"),
    ("git_worktree", "merge", "git_worktree_merge"),
    ("git_worktree", "remove", "git_worktree_remove"),
    ("github_actions", "run_list", "gh_run_list"),
    ("github_actions", "run_rerun", "gh_run_rerun"),
    ("github_actions", "run_view", "gh_run_view"),
    ("github_actions", "workflow_list", "gh_workflow_list"),
    ("github_actions", "workflow_run", "gh_workflow_run"),
    ("github_issue", "create", "gh_issue_create"),
    ("github_issue", "list", "gh_issue_list"),
    ("github_pr", "checks", "gh_pr_checks"),
    ("github_pr", "comment", "gh_pr_comment"),
    ("github_pr", "create", "gh_pr_create"),
    ("github_pr", "list", "gh_pr_list"),
    ("github_pr", "merge", "gh_pr_merge"),
    ("github_pr", "review", "gh_pr_review"),
    ("github_pr", "thread_resolve", "gh_thread_resolve"),
    ("github_pr", "view", "gh_pr_view"),
    ("github_release", "create", "gh_release_create"),
    ("github_release", "list", "gh_release_list"),
    ("github_repo", "status", "gh_status"),
    ("github_repo", "view", "gh_repo_view"),
    ("github_schedule", "delete", "gh_schedule_delete"),
    ("github_schedule", "get", "gh_schedule_get"),
    ("github_schedule", "save", "gh_schedule_save"),
    ("image_transform", "compare", "image_compare"),
    ("image_transform", "convert", "image_convert"),
    ("image_transform", "crop", "image_crop"),
    ("image_transform", "resize", "image_resize"),
    ("instructions", "read", "instructions_read"),
    ("instructions", "save", "instructions_save"),
    ("lsp_edit", "apply_edits", "lsp_apply_edits"),
    ("lsp_edit", "format", "lsp_format"),
    ("lsp_edit", "rename", "lsp_rename"),
    ("lsp_hierarchy", "call_hierarchy", "lsp_call_hierarchy"),
    ("lsp_hierarchy", "type_hierarchy", "lsp_type_hierarchy"),
    ("lsp_inspect", "code_actions", "lsp_code_actions"),
    ("lsp_inspect", "diagnostics", "lsp_diagnostics"),
    ("lsp_inspect", "document_symbols", "lsp_document_symbols"),
    ("lsp_inspect", "project_diagnostics", "diagnostics"),
    ("lsp_inspect", "status", "lsp_status"),
    ("lsp_inspect", "workspace_symbols", "lsp_workspace_symbols"),
    ("lsp_symbol", "declaration", "lsp_declaration"),
    ("lsp_symbol", "definition", "lsp_definition"),
    ("lsp_symbol", "hover", "lsp_hover"),
    ("lsp_symbol", "implementation", "lsp_implementation"),
    ("lsp_symbol", "references", "lsp_references"),
    ("lsp_symbol", "signature_help", "lsp_signature_help"),
    ("lsp_symbol", "type_definition", "lsp_type_definition"),
    ("mcp_catalog", "prompt_get", "get_mcp_prompt"),
    ("mcp_catalog", "prompt_list", "list_mcp_prompts"),
    ("mcp_catalog", "resource_list", "list_mcp_resources"),
    ("mcp_catalog", "resource_read", "read_mcp_resource"),
    ("mcp_connection", "events", "mcp_events"),
    ("mcp_connection", "remove", "mcp_server_remove"),
    ("mcp_connection", "save", "mcp_server_save"),
    ("mcp_connection", "wait", "mcp_wait"),
    ("media", "play", "play_media"),
    ("media", "play_audio", "audio_play"),
    ("media", "view", "view_media"),
    ("memory", "read", "memory_read"),
    ("memory", "search", "memory_search"),
    ("memory", "write", "memory_write"),
    ("model_provider", "list", "provider_list"),
    ("model_provider", "remove", "provider_remove"),
    ("model_provider", "save", "provider_save"),
    ("plugin", "connectors", "connector_list"),
    ("plugin", "install", "plugin_install"),
    ("plugin", "list", "plugin_list"),
    ("plugin", "registry_search", "mcp_registry_search"),
    ("plugin", "remove", "plugin_remove"),
    ("plugin", "search", "plugin_search"),
    ("plugin", "skill_search", "skill_search"),
    ("process", "list", "process_list"),
    ("process", "stats", "process_stats"),
    ("runtime_info", "context", "get_context_remaining"),
    ("runtime_info", "notifications", "read_notifications"),
    ("runtime_info", "time", "current_time"),
    ("session_manage", "context", "get_additional_context"),
    ("session_manage", "move", "session_move"),
    ("session_manage", "new_context", "new_context"),
    ("session_manage", "projects", "session_projects"),
    ("session_manage", "rename", "session_rename"),
    ("settings_profile", "apply", "profile_apply"),
    ("settings_profile", "list", "profile_list"),
    ("settings_profile", "remove", "profile_remove"),
    ("settings_profile", "save", "profile_save"),
    ("skill_manage", "inspect", "skill_inspect"),
    ("skill_manage", "remove", "skill_remove"),
    ("skill_manage", "save", "skill_save"),
    ("slash_command", "list", "command_list"),
    ("slash_command", "remove", "command_remove"),
    ("slash_command", "save", "command_save"),
    ("task_manage", "input", "task_input"),
    ("task_manage", "list", "task_list"),
    ("task_manage", "monitor", "task_monitor"),
    ("task_manage", "output", "task_output"),
    ("task_manage", "stop", "task_stop"),
    ("task_manage", "wait", "task_wait"),
    ("terminal", "close", "terminal_close"),
    ("terminal", "list", "terminal_list"),
    ("terminal", "open", "terminal_open"),
    ("terminal", "read", "terminal_read"),
    ("terminal", "resize", "terminal_resize"),
    ("terminal", "send", "terminal_send"),
    ("test", "coverage", "test_coverage"),
    ("test", "discover", "test_discover"),
    ("test", "flaky", "test_flaky"),
    ("test", "run", "test_run"),
    ("tracker", "add_dependency", "tracker_add_dependency"),
    ("tracker", "create", "tracker_create"),
    ("tracker", "delete", "tracker_delete"),
    ("tracker", "get", "tracker_get"),
    ("tracker", "read", "tracker_read"),
    ("tracker", "update", "tracker_update"),
    ("tracker", "visualize", "tracker_visualize"),
    ("tracker", "write", "tracker_write"),
    ("web_query", "search", "web_search"),
    ("web_query", "search_many", "web_search_many"),
    ("web_page", "compare", "web_compare"),
    ("web_page", "fetch", "web_fetch"),
];

type RouteIndex = HashMap<&'static str, (&'static str, &'static str)>;
static BY_NAME: std::sync::LazyLock<RouteIndex> = std::sync::LazyLock::new(|| {
    routes()
        .map(|(group, action, name)| (name, (group, action)))
        .collect()
});
static GROUPS: std::sync::LazyLock<std::collections::HashSet<&'static str>> =
    std::sync::LazyLock::new(|| routes().map(|entry| entry.0).collect());

fn routes() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    ROUTES.iter().copied().chain(bh_tools::toolbox_routes())
}

const SUMMARY_CHARS: usize = 110;

fn summary(description: &str) -> String {
    let mut words = String::new();
    for word in description.split_whitespace() {
        let ends = word.ends_with('.');
        let word = if ends { &word[..word.len() - 1] } else { word };
        if words.chars().count() + word.chars().count() > SUMMARY_CHARS {
            break;
        }
        if !words.is_empty() {
            words.push(' ');
        }
        words.push_str(word);
        if ends && words.chars().count() >= 20 {
            break;
        }
    }
    words
}

#[allow(clippy::too_many_lines)]
fn hint(name: &str) -> &'static str {
    match name {
        "agent_manage" => "child agents: create, change, choose their models",
        "app_history" => "see or undo changes to Barry",
        "app_settings" => "change Barry's own settings and default model",
        "automation" => "scheduled prompts",
        "benchmark" => "time, profile and memory growth of programs",
        "browser_session" => "open and use a website or local web app",
        "browser_inspect" => "read or screenshot the open website",
        "browser_interact" => "click, fill and script the open website",
        "checkpoint" => "file snapshots",
        "code_analysis" => "repository structure and impact",
        "code_metrics" => "report differences",
        "code_review" => "verify changes",
        "code_trace" => "data flow or Python execution",
        "code_scan" => "find secrets, injection, swallowed errors, leftovers",
        "code_measure" => "complexity, import cycles, coverage map, API changes",
        "project_audit" => "unused parts, routes, translations, accessibility, CI, env",
        "git_history" => "hotspots, owners, which commit broke it (bisect)",
        "git_compare" => "compare branches, read conflicts, release notes",
        "file_scan" => "duplicates, sizes, encodings across files",
        "file_peek" => "tail, hex, archives, image facts",
        "file_change" => "replace in many files, copy, move, JSON, ZIP, settle conflicts",
        "data_table" => "query, join, chart CSV and Parquet, make test data",
        "data_json" => "query, diff, validate, types from JSON",
        "log_analyze" => "patterns, errors, gaps, slow lines in logs",
        "text_tool" => "convert, extract and compare text",
        "calculate" => "exact math, dates, cron, units, colours",
        "web_inspect" => "API requests, page speed, uptime, headers, links",
        "package_info" => "real versions, holes, licences, upgrade notes",
        "system_info" => "programs, PATH, find or free a port",
        "computer_access" => "Windows accessibility",
        "docker" => "containers and images",
        "remote_host" => "commands and files on another computer over SSH",
        "android" => "phone or emulator: install, log, screen, tap",
        "office_file" => "Excel, Word, PowerPoint; make PDF",
        "code_docs" => "architecture diagram, API reference, OpenAPI client",
        "computer_input" | "computer_inspect" => "Windows desktop",
        "conversation" => "chat history",
        "delivery" => "export or share files",
        "game" => "NVGT and BGT",
        "git_changes" => "working or staged diff, single hunks",
        "git_worktree" => "linked checkouts",
        "github_actions" => "CI workflows and why they failed",
        "github_pr" => "pull requests, review threads and replies",
        "github_schedule" => "remote workflow schedules",
        "instructions" => "standing rules, also per model",
        "lsp_symbol" => "symbol at file position",
        "lsp_hierarchy" => "callers and inheritance",
        "lsp_inspect" => "language server",
        "lsp_edit" => "language-aware edits",
        "mcp_connection" => "add, connect, change or remove an MCP server",
        "media" => "image, video or sound",
        "memory" => "persistent notes",
        "model_provider" => "add or change a custom or local model server",
        "plugin" => "install or remove plugins and skills",
        "runtime_info" => "current session",
        "settings_profile" => "named sets of settings",
        "skill_manage" => "create or change skills, also per model",
        "slash_command" => "custom slash commands",
        "session_manage" => "conversation and project",
        "terminal" => "interactive programs, menus and REPLs",
        "tracker" => "persistent task dependencies",
        "web_page" => "read a public document as text",
        "web_query" => "search the web",
        "ast_search" | "ast_replace" => "syntax nodes",
        "code_mode" => "batch tool calls in JavaScript",
        "context_pack" => "relevant code within budget",
        "execute" => "Node.js",
        "read_document" => "PDF text",
        "read_external" => "outside project",
        "edit_symbol" => "whole declaration",
        "workflow_run" => "coordinate agents",
        "submit_and_exit" => "finish with final answer",
        "report_findings" => "structured review",
        "websocket_monitor" => "live messages",
        "audio_capture" => "record system sound, speech to text",
        "audio_inspect" => "loudness, silence, duration",
        "audio_transform" => "convert, trim and normalise sound",
        "database" => "read-only SQL and diagrams: SQLite, PostgreSQL, MySQL",
        "debugger" => "breakpoints, stepping and variables",
        "deps_update" => "update project dependencies",
        "enter_plan_mode" => "plan before changing files",
        "file_inspect" => "hash, size and exact comparison",
        "generate_image" => "draw a picture from a description",
        "generate_video" => "make a short clip from a description",
        "git_add" => "stage files",
        "git_commit" => "save staged work",
        "git_inspect" => "history, blame, branches and tags",
        "git_sync" => "exchange commits with the remote",
        "git_workspace" => "switch branch, stash, stage hunks, delete branches",
        "github_issue" => "bug reports",
        "github_release" => "published versions",
        "github_repo" => "repository facts",
        "image_transform" => "resize, crop, convert, read text in pictures",
        "mcp_catalog" => "prompts and resources of MCP servers",
        "notebook_edit" => "Jupyter cells",
        "notify_user" => "Windows notification",
        "nvgt_api_search" => "NVGT documentation",
        "process" => "running programs of this session",
        "send_message" => "write to another agent",
        "sleep" => "wait a moment",
        "suggest_extensions" => "offer plugins that fit the project",
        _ => "",
    }
}

const AREAS: &[(&str, &str, &[&str])] = &[
    (
        "files",
        "read, compare, move and change many files, archives, documents",
        &[
            "directory",
            "file_change",
            "file_inspect",
            "file_peek",
            "file_scan",
            "multi_edit",
            "apply_patch",
            "notebook_edit",
            "read_document",
            "read_external",
            "read_many_files",
            "checkpoint",
            "office_file",
        ],
    ),
    (
        "code",
        "search by meaning, symbols, structure, quality and security of code",
        &[
            "ast_replace",
            "ast_search",
            "code_analysis",
            "code_measure",
            "code_metrics",
            "code_review",
            "code_scan",
            "code_search",
            "code_trace",
            "context_pack",
            "edit_symbol",
            "lsp_edit",
            "lsp_hierarchy",
            "lsp_inspect",
            "lsp_symbol",
            "code_docs",
        ],
    ),
    (
        "build",
        "tests, checks, debugging, speed, packages and project health",
        &[
            "benchmark",
            "debugger",
            "deps_update",
            "package_info",
            "project_audit",
            "project_check",
            "test",
            "game",
            "nvgt_api_search",
        ],
    ),
    (
        "git",
        "changes, history, branches and GitHub",
        &[
            "git_add",
            "git_changes",
            "git_commit",
            "git_compare",
            "git_history",
            "git_inspect",
            "git_sync",
            "git_workspace",
            "git_worktree",
            "github_actions",
            "github_issue",
            "github_pr",
            "github_release",
            "github_repo",
            "github_schedule",
        ],
    ),
    (
        "data",
        "tables, JSON, databases, logs, text and exact math",
        &[
            "calculate",
            "data_json",
            "data_table",
            "database",
            "log_analyze",
            "text_tool",
        ],
    ),
    (
        "web",
        "search, pages, a real browser and API requests",
        &[
            "browser_inspect",
            "browser_interact",
            "browser_session",
            "web_inspect",
            "web_page",
            "web_query",
            "websocket_monitor",
        ],
    ),
    (
        "media",
        "pictures, sound and video",
        &[
            "audio_capture",
            "audio_inspect",
            "audio_transform",
            "generate_image",
            "generate_video",
            "image_transform",
            "media",
        ],
    ),
    (
        "system",
        "programs, terminals, containers, devices and the Windows desktop",
        &[
            "computer_access",
            "computer_input",
            "computer_inspect",
            "execute",
            "process",
            "system_info",
            "terminal",
            "docker",
            "remote_host",
            "android",
        ],
    ),
    (
        "agents",
        "child agents, plans and long task lists",
        &[
            "agent_manage",
            "code_mode",
            "enter_plan_mode",
            "plan_ready",
            "send_message",
            "sleep",
            "tracker",
            "workflow_run",
            "report_findings",
            "submit_and_exit",
        ],
    ),
    (
        "memory",
        "notes, rules, earlier conversations and this session",
        &[
            "conversation",
            "instructions",
            "memory",
            "record_learning",
            "runtime_info",
            "session_manage",
        ],
    ),
    (
        "barry",
        "Barry's settings, plugins, skills, MCP servers and notifications",
        &[
            "app_history",
            "app_settings",
            "automation",
            "delivery",
            "mcp_catalog",
            "mcp_connection",
            "model_provider",
            "notify_user",
            "plugin",
            "request_permissions",
            "settings_profile",
            "skill_manage",
            "slash_command",
            "suggest_extensions",
        ],
    ),
];

pub(super) fn index(catalog: &[ToolSpec], selected: &std::collections::HashSet<&str>) -> String {
    let mut text = String::from(
        "More tools, by area. Load one with tool_search(its name or the job in a few words), then call it next turn. tool_search with an area name lists what its tools do. Look here before writing a script.\n",
    );
    let waiting: Vec<&ToolSpec> = catalog
        .iter()
        .filter(|tool| !selected.contains(tool.name.as_str()))
        .collect();
    let mut placed = std::collections::HashSet::new();
    for (area, about, members) in AREAS {
        let names: Vec<&str> = waiting
            .iter()
            .filter(|tool| {
                tool.origin == ToolOrigin::Builtin && members.contains(&tool.name.as_str())
            })
            .map(|tool| tool.name.as_str())
            .collect();
        if names.is_empty() {
            continue;
        }
        let _ = writeln!(text, "{area} ({about}): {}", names.join(", "));
        placed.extend(names);
    }
    for tool in waiting {
        if !placed.contains(tool.name.as_str()) {
            text.push_str(&guide(tool));
            text.push('\n');
        }
    }
    text
}

pub(super) fn area(query: &str, catalog: &[ToolSpec]) -> Option<String> {
    let wanted = query.trim().to_ascii_lowercase();
    let (_, _, members) = AREAS.iter().find(|(name, _, _)| *name == wanted)?;
    let lines: Vec<String> = catalog
        .iter()
        .filter(|tool| tool.origin == ToolOrigin::Builtin && members.contains(&tool.name.as_str()))
        .map(guide)
        .collect();
    (!lines.is_empty()).then(|| {
        format!(
            "{}\nLoad the one you need with tool_search and its name.",
            lines.join("\n")
        )
    })
}

fn guide(tool: &ToolSpec) -> String {
    if tool.origin != ToolOrigin::Builtin {
        return format!("{} - {}", tool.name, summary(&tool.description));
    }
    let mut line = tool.name.clone();
    let schema: Value =
        serde_json::from_str(tool.input_schema.get()).expect("valid built-in schema");
    let properties = &schema["properties"];
    if let Some(actions) = properties["action"]["enum"].as_array() {
        line.push('(');
        for (index, action) in actions.iter().enumerate() {
            if index > 0 {
                line.push(',');
            }
            line.push_str(action.as_str().expect("string action"));
        }
        line.push(')');
        if let Some(inner) = properties["sub_action"]["enum"].as_array() {
            let owner = match tool.name.as_str() {
                "browser_session" => "attach",
                "computer_access" => "accessibility",
                "github_pr" => "review",
                "git_workspace" => "stash",
                _ => "",
            };
            line.push(' ');
            if !owner.is_empty() {
                line.push_str(owner);
                line.push('.');
            }
            line.push_str("sub_action=");
            line.push_str(
                &inner
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
    }
    let hint = hint(&tool.name);
    if !hint.is_empty() {
        line.push_str(" - ");
        line.push_str(hint);
    }
    line
}

pub(super) fn family(name: &str) -> &str {
    BY_NAME.get(name).map_or(name, |entry| entry.0)
}

pub(super) fn lookup(query: &str, catalog: &[ToolSpec]) -> Option<String> {
    let id = query.trim().to_ascii_lowercase();
    let &(group, action) = BY_NAME.get(id.as_str())?;
    let entry = catalog
        .iter()
        .find(|tool| tool.name == group && tool.origin == ToolOrigin::Builtin);
    let available = entry
        .and_then(|tool| serde_json::from_str::<Value>(tool.input_schema.get()).ok())
        .is_some_and(|schema| {
            schema["properties"]["action"]["enum"]
                .as_array()
                .is_some_and(|actions| actions.iter().any(|item| item == action))
        });
    Some(if available {
        format!("Use {group} with action {action} for {id}.")
    } else {
        format!("No tool matches {id}.")
    })
}

pub(crate) fn operation_name(call: &ToolUseBlock) -> &str {
    if !GROUPS.contains(call.name.as_str()) {
        return &call.name;
    }
    let Ok(args) = serde_json::from_str::<Value>(call.arguments.as_str()) else {
        return &call.name;
    };
    target(&call.name, &args["action"]).unwrap_or(&call.name)
}

fn target(group: &str, action: &Value) -> Option<&'static str> {
    routes()
        .find(|&(name, op, _)| name == group && action == op)
        .map(|entry| entry.2)
}

pub(crate) fn project(catalog: &[ToolSpec]) -> Vec<ToolSpec> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    let mut tools = Vec::with_capacity(catalog.len());
    for tool in catalog {
        if tool.origin == ToolOrigin::Builtin
            && let Some(&(group, action)) = BY_NAME.get(tool.name.as_str())
        {
            groups.entry(group).or_default().push((action, tool));
        } else {
            tools.push(tool.clone());
        }
    }
    for (group, mut entries) in groups {
        entries.sort_by_key(|entry| entry.0);
        tools.push(group_spec(group, &entries));
    }
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    tools
}

fn group_spec(group: &str, entries: &[(&str, &ToolSpec)]) -> ToolSpec {
    let mut fields = BTreeMap::<String, Vec<Value>>::new();
    let mut signatures = Vec::new();
    let mut descriptions = BTreeMap::new();
    let mut required = vec!["action".to_owned()];
    let mut counts = BTreeMap::<String, usize>::new();
    for &(action, tool) in entries {
        let schema: Value =
            serde_json::from_str(tool.input_schema.get()).expect("valid built-in schema");
        let mut parameters = Vec::new();
        for (key, field) in schema["properties"].as_object().expect("object schema") {
            let name = if key == "action" {
                "sub_action"
            } else {
                key.as_str()
            };
            let mandatory = schema["required"]
                .as_array()
                .is_some_and(|keys| keys.iter().any(|k| k == key));
            if mandatory {
                *counts.entry(name.to_owned()).or_default() += 1;
            }
            parameters.push(format!("{name}{}", if mandatory { "" } else { "?" }));
            let variants = fields.entry(name.to_owned()).or_default();
            let mut value = field.clone();
            if let Some(obj) = value.as_object_mut()
                && let Some(description) = obj.remove("description")
            {
                descriptions.entry(name.to_owned()).or_insert(description);
            }
            if !variants.contains(&value) {
                variants.push(value);
            }
        }
        let summary = tool
            .description
            .split_once(". ")
            .map_or(tool.description.as_str(), |s| s.0);
        signatures.push(format!(
            "{action}({}) [{name}] {summary}",
            parameters.join(", "),
            name = tool.name
        ));
    }
    required.extend(
        counts
            .into_iter()
            .filter_map(|(key, n)| (n == entries.len()).then_some(key)),
    );
    let actions: Vec<_> = entries.iter().map(|e| e.0).collect();
    let mut properties = json!({"action":{"type":"string","enum":actions}});
    for (key, mut variants) in fields {
        properties[&key] = if variants.len() == 1 {
            let mut field = variants.remove(0);
            if let Some(description) = descriptions.remove(&key) {
                field["description"] = description;
            }
            field
        } else {
            json!({"anyOf":variants})
        };
    }
    let schema = json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
    super::spec(
        group,
        &format!(
            "action(fields, ? optional) [permission ID]\n{}",
            signatures.join("\n")
        ),
        &schema.to_string(),
    )
}

pub(super) fn resolve(call: &mut ToolUseBlock, catalog: &[ToolSpec]) -> Result<(), String> {
    if !GROUPS.contains(call.name.as_str()) {
        super::repair::call(call, catalog);
        return Ok(());
    }
    let mut args: Value =
        serde_json::from_str(call.arguments.as_str()).map_err(|e| e.to_string())?;
    if let Value::String(text) = &args
        && let Ok(inner) = serde_json::from_str(text)
    {
        args = inner;
    }
    let fields = args.as_object_mut().ok_or("Expected an argument object.")?;
    let action = fields.remove("action").ok_or("Missing action.")?;
    let target =
        target(&call.name, &action).ok_or_else(|| format!("Unknown action for {}.", call.name))?;
    let spec = catalog
        .iter()
        .find(|t| t.origin == ToolOrigin::Builtin && t.name == target)
        .ok_or("This action is unavailable in this session.")?;
    if let Some(inner) = fields.remove("sub_action") {
        fields.insert("action".into(), inner);
    }
    let schema: Value = serde_json::from_str(spec.input_schema.get()).map_err(|e| e.to_string())?;
    let args = super::repair::arguments(args, &schema, 0);
    validate(&schema, &args, &spec.name)?;
    call.arguments = JsonText::new(args.to_string()).map_err(|e| e.to_string())?;
    call.name.clone_from(&spec.name);
    Ok(())
}

fn validate(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let length_valid = |length: usize, min: &str, max: &str| {
        let length = u64::try_from(length).unwrap_or(u64::MAX);
        schema[min].as_u64().is_none_or(|v| length >= v)
            && schema[max].as_u64().is_none_or(|v| length <= v)
    };
    let within = |n: f64, min: &str, max: &str| {
        schema[min].as_f64().is_none_or(|v| n >= v) && schema[max].as_f64().is_none_or(|v| n <= v)
    };
    let valid = match (schema["type"].as_str(), value) {
        (Some("object"), Value::Object(fields)) => {
            if let Some(keys) = schema["required"].as_array() {
                for key in keys.iter().filter_map(Value::as_str) {
                    if !fields.contains_key(key) {
                        return Err(format!("Missing {path}.{key}."));
                    }
                }
            }
            for (key, item) in fields {
                if let Some(field) = schema["properties"].get(key) {
                    validate(field, item, &format!("{path}.{key}"))?;
                } else if schema["additionalProperties"] == false {
                    return Err(format!("Unexpected field {path}.{key}."));
                }
            }
            true
        }
        (Some("array"), Value::Array(items)) => {
            if !length_valid(items.len(), "minItems", "maxItems") {
                return Err(format!("Invalid item count for {path}."));
            }
            for (i, item) in items.iter().enumerate() {
                validate(&schema["items"], item, &format!("{path}[{i}]"))?;
            }
            true
        }
        (Some("string"), Value::String(s)) => {
            length_valid(s.chars().count(), "minLength", "maxLength")
        }
        (Some("integer" | "number"), Value::Number(n)) => {
            (schema["type"] == "number" || n.is_i64() || n.is_u64())
                && n.as_f64().is_some_and(|n| within(n, "minimum", "maximum"))
        }
        (Some("boolean"), Value::Bool(_)) | (None, _) => true,
        _ => false,
    };
    if valid
        && schema["enum"]
            .as_array()
            .is_none_or(|choices| choices.contains(value))
    {
        Ok(())
    } else {
        Err(format!("Invalid value for {path}."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn call(name: &str, args: &Value) -> ToolUseBlock {
        ToolUseBlock {
            call_id: bh_types::ToolCallId::new("route"),
            name: name.into(),
            arguments: JsonText::new(args.to_string()).unwrap(),
            provider_item_id: None,
        }
    }

    fn example(schema: &Value) -> Value {
        if let Some(first) = schema["enum"].as_array().and_then(|v| v.first()) {
            return first.clone();
        }
        match schema["type"].as_str() {
            Some("object") => {
                let mut value = json!({});
                if let Some(fields) = schema["properties"].as_object() {
                    for (key, field) in fields {
                        value[key] = example(field);
                    }
                }
                value
            }
            Some("array") => Value::Array(vec![
                example(&schema["items"]);
                usize::try_from(
                    schema["minItems"].as_u64().unwrap_or(1)
                )
                .unwrap()
            ]),
            Some("boolean") => json!(true),
            Some("integer" | "number") => schema.get("minimum").cloned().unwrap_or(json!(1)),
            _ => json!(
                "x".repeat(usize::try_from(schema["minLength"].as_u64().unwrap_or(1)).unwrap())
            ),
        }
    }

    #[test]
    fn every_operation_has_one_reversible_route() {
        let catalog = super::super::tools_for(true);
        let projected = project(&catalog);
        assert_eq!(catalog.len(), 509);
        assert_eq!(projected.len(), 123);
        let mut targets = HashSet::new();
        let mut routes = HashSet::new();
        for (group, action, name) in super::routes() {
            assert!(targets.insert(name));
            assert!(routes.insert((group, action)));
            assert!(!catalog.iter().any(|t| t.name == group));
            let spec = catalog
                .iter()
                .find(|t| t.name == name)
                .unwrap_or_else(|| panic!("{name}"));
            let schema: Value = serde_json::from_str(spec.input_schema.get()).unwrap();
            let expected = example(&schema);
            let mut args = expected.clone();
            if let Some(inner) = args.as_object_mut().unwrap().remove("action") {
                args["sub_action"] = inner;
            }
            args["action"] = json!(action);
            let mut request = call(group, &args);
            assert_eq!(operation_name(&request), name);
            resolve(&mut request, &catalog).unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(request.name, name);
            assert_eq!(
                serde_json::from_str::<Value>(request.arguments.as_str()).unwrap(),
                expected
            );
        }
        for spec in &catalog {
            assert_eq!(
                projected
                    .iter()
                    .filter(|t| t.name == family(&spec.name))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn filtered_actions_and_unrelated_fields_fail_closed() {
        let catalog: Vec<_> = super::super::tools_for(true)
            .into_iter()
            .filter(|t| t.name == "gh_pr_view")
            .collect();
        let projected = project(&catalog);
        assert!(!projected[0].input_schema.get().contains("merge"));
        assert_eq!(
            lookup("gh_pr_merge", &projected).unwrap(),
            "No tool matches gh_pr_merge."
        );
        assert_eq!(
            lookup("gh_pr_view", &projected).unwrap(),
            "Use github_pr with action view for gh_pr_view."
        );
        for args in [
            json!({}),
            json!({"action":"merge","number":1}),
            json!({"action":"view"}),
            json!({"action":"view","number":"first"}),
            json!({"action":"view","number":1,"body":"unexpected"}),
        ] {
            assert!(resolve(&mut call("github_pr", &args), &catalog).is_err());
        }
        let mut request = call("github_pr", &json!({"action":"view","number":1}));
        resolve(&mut request, &catalog).unwrap();
        assert_eq!(request.name, "gh_pr_view");
        let mut request = call("github_pr", &json!({"action":"view","number":"1"}));
        resolve(&mut request, &catalog).unwrap();
        assert_eq!(request.arguments.as_str(), r#"{"number":1}"#);
    }
}
