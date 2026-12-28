#![allow(clippy::needless_pass_by_value)]

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use bh_config::Settings;
use bh_types::ipc::ErrorEnvelope;
use serde::Serialize;
use tauri::{Emitter, Manager, State};

use crate::commands::AppState;

const EXTENSIONS_CHANGED: &str = "extensions-changed";
const FIRST_RUN_DELAY: Duration = Duration::from_secs(20);
const FIRST_RUN_RETRY_DELAY: Duration = Duration::from_secs(600);
const FIRST_RUN_ROUNDS: usize = 6;
const TURN_SYNC_WAIT: Duration = Duration::from_millis(1500);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstructionView {
    pub label: String,
    pub chars: usize,
    pub truncated: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillView {
    pub name: String,
    pub description: String,
    pub source: String,
    pub official: bool,
    pub path: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginView {
    pub name: String,
    pub version: String,
    pub description: String,
    pub source: String,
    pub skills: usize,
    pub instructions: usize,
    pub servers: usize,
    pub problem: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct ServerView {
    pub id: String,
    pub name: String,
    pub transport: String,
    pub enabled: bool,
    pub running: bool,
    pub tools: usize,
    pub error: Option<String>,
    pub builtin: bool,
    pub oauth: bool,
    pub oauth_signed_in: bool,
    pub oauth_expires_at: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogView {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub description: String,
    pub source: String,
    pub installed: bool,
    pub installed_skills: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionsView {
    pub trio_phase: Option<String>,
    pub global: String,
    pub instructions: Vec<InstructionView>,
    pub skills: Vec<SkillView>,
    pub plugins: Vec<PluginView>,
    pub servers: Vec<ServerView>,
}

pub fn active_project_path(settings: &Settings) -> Option<PathBuf> {
    let id = settings.active_project.as_deref()?;
    settings
        .projects
        .iter()
        .find(|project| project.id == id || project.path == id)
        .map(|project| PathBuf::from(&project.path))
}

async fn view(state: &AppState, project: Option<&Path>) -> ExtensionsView {
    let extensions = state.extensions();
    let workspace = extensions.discover(project);
    let settings = state.settings();
    let servers = extensions
        .mcp()
        .status(&bh_ext::Extensions::servers_from_plugins(
            &workspace.plugins,
            &settings.mcp_servers,
        ))
        .await;
    let official: Vec<String> = bh_ext::catalog::entries()
        .iter()
        .flat_map(|entry| bh_ext::catalog::status(entry, extensions.global()).installed_skills)
        .collect();
    let builtin_servers = builtin_server_ids();
    let configured_servers: Vec<String> = settings
        .mcp_servers
        .iter()
        .map(|server| server.id.clone())
        .collect();
    ExtensionsView {
        trio_phase: project
            .and_then(bh_router::load_state)
            .map(|state| state.phase.name().to_owned()),
        global: extensions.global().display().to_string(),
        instructions: workspace
            .instructions
            .iter()
            .map(|file| InstructionView {
                label: file.label.clone(),
                chars: file.text.chars().count(),
                truncated: file.truncated,
            })
            .collect(),
        skills: workspace
            .skills
            .iter()
            .map(|skill| SkillView {
                name: skill.name.clone(),
                description: skill.description.clone(),
                source: match &skill.source {
                    bh_ext::skills::Source::Global => "global".to_owned(),
                    bh_ext::skills::Source::Project => "project".to_owned(),
                    bh_ext::skills::Source::Plugin(name) => format!("plugin {name}"),
                    bh_ext::skills::Source::Builtin => "built-in".to_owned(),
                },
                official: matches!(skill.source, bh_ext::skills::Source::Builtin)
                    || (official.contains(&skill.name)
                        && matches!(skill.source, bh_ext::skills::Source::Global)),
                path: skill.path.display().to_string(),
            })
            .collect(),
        plugins: workspace
            .plugins
            .iter()
            .map(|plugin| PluginView {
                name: plugin.name.clone(),
                version: plugin.version.clone(),
                description: plugin.description.clone(),
                source: match plugin.source {
                    bh_ext::plugins::Source::Global => "global".to_owned(),
                    bh_ext::plugins::Source::Project => "project".to_owned(),
                    bh_ext::plugins::Source::Builtin => "builtin".to_owned(),
                },
                skills: plugin.skills.len(),
                instructions: plugin.instructions.len(),
                servers: plugin.mcp_servers.len(),
                problem: plugin.problem.clone(),
            })
            .collect(),
        servers: servers
            .into_iter()
            .map(|server| {
                let builtin = builtin_servers.contains(&server.id)
                    && !configured_servers.contains(&server.id);
                let oauth_spec = settings
                    .mcp_servers
                    .iter()
                    .find(|spec| spec.id == server.id && spec.oauth);
                let oauth_state = oauth_spec.map(|spec| bh_ext::mcp::oauth::status(&spec.id));
                ServerView {
                    id: server.id,
                    name: server.name,
                    transport: server.transport,
                    enabled: server.enabled,
                    running: server.running,
                    tools: server.tools,
                    error: server.error,
                    builtin,
                    oauth: oauth_spec.is_some(),
                    oauth_signed_in: oauth_state.as_ref().is_some_and(|state| state.signed_in),
                    oauth_expires_at: oauth_state.and_then(|state| state.expires_at),
                }
            })
            .collect(),
    }
}

fn builtin_server_ids() -> Vec<String> {
    bh_ext::plugins::builtin()
        .iter()
        .flat_map(|plugin| plugin.mcp_servers.iter().map(|server| server.id.clone()))
        .collect()
}

#[tauri::command]
pub async fn extensions_get(
    state: State<'_, AppState>,
    project: Option<String>,
) -> Result<ExtensionsView, ErrorEnvelope> {
    let path = project.filter(|path| !path.is_empty()).map(PathBuf::from);
    Ok(view(&state, path.as_deref()).await)
}

#[tauri::command]
pub async fn mcp_sync(state: State<'_, AppState>) -> Result<ExtensionsView, ErrorEnvelope> {
    let settings = state.settings();
    let project = active_project_path(&settings);
    let extensions = state.extensions();
    let servers = extensions.servers(project.as_deref(), &settings.mcp_servers);
    extensions.mcp_sync(&servers, project.as_deref()).await;
    Ok(view(&state, project.as_deref()).await)
}

fn request_failure(message: String) -> ErrorEnvelope {
    ErrorEnvelope {
        code: bh_types::ErrorCode::InvalidRequest,
        message,
        retryable: false,
        user_action: None,
        request_id: None,
        correlation_id: "mcp-oauth".to_owned(),
    }
}

fn oauth_server(
    state: &AppState,
    server_id: &str,
) -> Result<bh_types::McpServerSpec, ErrorEnvelope> {
    let settings = state.settings();
    let spec = settings
        .mcp_servers
        .iter()
        .find(|server| server.id == server_id)
        .cloned()
        .ok_or_else(|| {
            request_failure(format!("no MCP server named {server_id:?} is configured"))
        })?;
    let spec = spec
        .sanitized()
        .ok_or_else(|| request_failure(format!("the MCP server {server_id:?} is not valid")))?;
    if spec.transport != bh_types::McpTransport::Http {
        return Err(request_failure(
            "OAuth sign-in works only with an http MCP server.".to_owned(),
        ));
    }
    Ok(spec)
}

#[tauri::command(async)]
pub fn mcp_oauth_status(server_id: String) -> bh_ext::mcp::oauth::OAuthStatus {
    bh_ext::mcp::oauth::status(&server_id)
}

#[tauri::command]
pub async fn mcp_oauth_sign_in(
    state: State<'_, AppState>,
    server_id: String,
) -> Result<bh_ext::mcp::oauth::OAuthStatus, ErrorEnvelope> {
    let spec = oauth_server(&state, &server_id)?;
    let outcome = bh_ext::mcp::oauth::authorize(&spec, |url| {
        if let Err(error) = open::that_detached(url) {
            tracing::warn!(%error, "the sign-in page could not be opened");
        }
    })
    .await;
    let status = outcome.map_err(request_failure)?;
    crate::audit::record(
        "mcp_oauth_sign_in",
        serde_json::json!({"server": server_id}),
    );
    let settings = state.settings();
    let project = active_project_path(&settings);
    let extensions = state.extensions();
    let servers = extensions.servers(project.as_deref(), &settings.mcp_servers);
    extensions.mcp_sync(&servers, project.as_deref()).await;
    Ok(status)
}

#[tauri::command]
pub async fn mcp_oauth_sign_out(
    state: State<'_, AppState>,
    server_id: String,
) -> Result<bh_ext::mcp::oauth::OAuthStatus, ErrorEnvelope> {
    bh_ext::mcp::oauth::sign_out(&server_id).map_err(request_failure)?;
    crate::audit::record(
        "mcp_oauth_sign_out",
        serde_json::json!({"server": server_id}),
    );
    let settings = state.settings();
    let project = active_project_path(&settings);
    let extensions = state.extensions();
    let servers = extensions.servers(project.as_deref(), &settings.mcp_servers);
    extensions.mcp_sync(&servers, project.as_deref()).await;
    Ok(bh_ext::mcp::oauth::OAuthStatus {
        signed_in: false,
        expires_at: None,
    })
}

fn kind_name(kind: bh_ext::catalog::CatalogKind) -> &'static str {
    match kind {
        bh_ext::catalog::CatalogKind::Skill => "skill",
        bh_ext::catalog::CatalogKind::Plugin => "plugin",
    }
}

fn catalog_entry(entry: &bh_ext::catalog::CatalogEntry, global: &Path) -> CatalogView {
    let status = bh_ext::catalog::status(entry, global);
    CatalogView {
        id: status.id,
        kind: kind_name(status.kind).to_owned(),
        name: status.name,
        description: status.description,
        source: status.source,
        installed: status.installed,
        installed_skills: status.installed_skills,
    }
}

fn catalog_failure(message: String) -> ErrorEnvelope {
    ErrorEnvelope {
        code: bh_types::ErrorCode::Internal,
        message,
        retryable: true,
        user_action: None,
        request_id: None,
        correlation_id: "catalog".to_owned(),
    }
}

fn catalog_unknown(id: &str) -> ErrorEnvelope {
    ErrorEnvelope {
        code: bh_types::ErrorCode::InvalidRequest,
        message: format!("no extension named {id} is in the catalog"),
        retryable: false,
        user_action: None,
        request_id: None,
        correlation_id: "catalog".to_owned(),
    }
}

#[tauri::command(async)]
pub fn catalog_list(state: State<'_, AppState>) -> Vec<CatalogView> {
    let global = state.extensions().global().to_path_buf();
    bh_ext::catalog::entries()
        .iter()
        .map(|entry| catalog_entry(entry, &global))
        .collect()
}

#[tauri::command]
pub async fn catalog_install(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    id: String,
) -> Result<CatalogView, ErrorEnvelope> {
    let entry = bh_ext::catalog::find(&id).ok_or_else(|| catalog_unknown(&id))?;
    let global = state.extensions().global().to_path_buf();
    let outcome = bh_ext::catalog::install(entry, &global).await;
    outcome.map_err(|error| catalog_failure(error.to_string()))?;
    notify_changes(&app);
    Ok(catalog_entry(entry, &global))
}

#[tauri::command(async)]
pub fn catalog_remove(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    id: String,
) -> Result<CatalogView, ErrorEnvelope> {
    let entry = bh_ext::catalog::find(&id).ok_or_else(|| catalog_unknown(&id))?;
    let global = state.extensions().global().to_path_buf();
    bh_ext::catalog::remove(entry, &global).map_err(catalog_failure)?;
    notify_changes(&app);
    Ok(catalog_entry(entry, &global))
}

pub async fn sync_for_turn(
    extensions: std::sync::Arc<bh_ext::Extensions>,
    servers: Vec<bh_types::McpServerSpec>,
    project: Option<PathBuf>,
) {
    let synced = crate::bounded::within(TURN_SYNC_WAIT, async move {
        extensions.mcp_sync(&servers, project.as_deref()).await;
    })
    .await;
    if synced.is_none() {
        tracing::info!("mcp servers are still starting; they join a later turn");
    }
}

pub(crate) fn notify_changes(app: &tauri::AppHandle) {
    if let Err(error) = app.emit(EXTENSIONS_CHANGED, ()) {
        tracing::warn!(%error, "the extensions change could not be announced");
    }
}

pub fn spawn_launch_sync(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let settings = state.settings();
        let project = active_project_path(&settings);
        let extensions = state.shared_extensions();
        let servers = extensions.servers(project.as_deref(), &settings.mcp_servers);
        extensions.mcp_sync(&servers, project.as_deref()).await;
        notify_changes(&app);
    });
}

pub fn spawn_first_run(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_RUN_DELAY).await;
        let global = app.state::<AppState>().extensions().global().to_path_buf();
        for round in 0..FIRST_RUN_ROUNDS {
            let report = bh_ext::catalog::seed::run(&global, |entry| {
                let global = global.clone();
                async move { bh_ext::catalog::install_skills(entry, &global).await }
            })
            .await;
            if !report.installed.is_empty()
                && let Err(error) = app.emit(EXTENSIONS_CHANGED, &report.installed)
            {
                tracing::warn!(%error, "the extensions change could not be announced");
            }
            if report.offline.is_empty() {
                return;
            }
            tracing::info!(
                round,
                pending = ?report.offline,
                "recommended extensions are waiting for a network connection"
            );
            tokio::time::sleep(FIRST_RUN_RETRY_DELAY).await;
        }
    });
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomAgentView {
    pub name: String,
    pub description: String,
    pub role: String,
    pub tools: Vec<String>,
    pub model: Option<String>,
}

#[tauri::command(async)]
pub fn custom_agents_list(project: Option<String>) -> Vec<CustomAgentView> {
    let root = project.map(PathBuf::from);
    crate::subagents::custom::discover(root.as_deref())
        .into_iter()
        .map(|agent| CustomAgentView {
            name: agent.name,
            description: agent.description,
            role: agent.base.name().to_owned(),
            tools: agent.tools.unwrap_or_default(),
            model: match (agent.provider, agent.model) {
                (Some(provider), Some(model)) => Some(format!("{provider}/{model}")),
                (None, Some(model)) => Some(model),
                _ => None,
            },
        })
        .collect()
}
