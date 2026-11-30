use std::path::{Path, PathBuf};

use bh_config::Settings;
use bh_types::ipc::ErrorEnvelope;
use serde::Serialize;
use tauri::State;

use crate::commands::AppState;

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
pub struct ServerView {
    pub id: String,
    pub name: String,
    pub transport: String,
    pub enabled: bool,
    pub running: bool,
    pub tools: usize,
    pub error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionsView {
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
        .status(&extensions.servers(project, &settings.mcp_servers))
        .await;
    ExtensionsView {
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
                },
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
                },
                skills: plugin.skills.len(),
                instructions: plugin.instructions.len(),
                servers: plugin.mcp_servers.len(),
                problem: plugin.problem.clone(),
            })
            .collect(),
        servers: servers
            .into_iter()
            .map(|server| ServerView {
                id: server.id,
                name: server.name,
                transport: server.transport,
                enabled: server.enabled,
                running: server.running,
                tools: server.tools,
                error: server.error,
            })
            .collect(),
    }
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
