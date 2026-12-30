#![allow(clippy::needless_pass_by_value, clippy::unused_async)]

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use bh_config::{ProjectEntry, Settings};
use bh_store::{SessionSummary, SessionView, Store, StoreError, StoredMessage};
use bh_types::{ErrorCode, ipc::ErrorEnvelope};
use tauri::State;

use crate::commands::AppState;

pub const LIST_LIMIT: usize = u32::MAX as usize;
const TITLE_MAX: usize = 120;
const SEARCH_LIMIT: usize = 100;
const FILES_LIMIT: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectContext {
    Open(ProjectEntry),
    Unreadable(ProjectEntry),
    Absent,
}

impl ProjectContext {
    pub fn root(&self) -> Option<PathBuf> {
        match self {
            Self::Open(entry) => Some(PathBuf::from(entry.path.as_str())),
            Self::Unreadable(_) | Self::Absent => None,
        }
    }
}

pub fn turn_project(store: &Store, settings: &Settings, session: &str) -> ProjectContext {
    adopt(store, settings, session);
    let Some(id) = store
        .view(session)
        .ok()
        .flatten()
        .and_then(|view| view.project)
    else {
        return ProjectContext::Absent;
    };
    match settings.projects.iter().find(|project| project.id == id) {
        Some(entry) if Path::new(&entry.path).is_dir() => ProjectContext::Open(entry.clone()),
        Some(entry) => ProjectContext::Unreadable(entry.clone()),
        None => ProjectContext::Absent,
    }
}

pub fn settings_in_folder(settings: Settings, folder: &Path) -> Settings {
    let Ok(folder) = folder.canonicalize() else {
        return settings;
    };
    let project = settings
        .projects
        .iter()
        .find(|project| {
            Path::new(&project.path)
                .canonicalize()
                .is_ok_and(|path| path == folder)
        })
        .map(|project| project.id.clone());
    settings.for_project(project.as_deref())
}

fn adopt(store: &Store, settings: &Settings, session: &str) {
    let Some(entry) = settings
        .active_project
        .as_deref()
        .and_then(|id| known_project(settings, id).ok())
    else {
        return;
    };
    if let Err(error) = store.adopt_project(session, &entry.id) {
        tracing::warn!(%error, "the session project could not be saved");
    }
}

#[tauri::command]
pub async fn session_new(
    state: State<'_, AppState>,
    project: Option<String>,
) -> Result<SessionView, ErrorEnvelope> {
    let store = open(&state)?;
    let view = create(&store, &state.settings(), project.as_deref())?;
    if project.is_some() {
        remember_project(&state, view.project.clone())?;
    }
    Ok(view)
}

#[tauri::command]
pub async fn session_load(
    state: State<'_, AppState>,
    id: String,
) -> Result<SessionView, ErrorEnvelope> {
    let store = open(&state)?;
    adopt(&store, &state.settings(), &id);
    let view = load(&store, &id)?;
    if view.project.is_some() {
        remember_project(&state, view.project.clone())?;
    }
    state.seed_session(&view.id, &view.messages);
    Ok(view)
}

#[tauri::command]
pub async fn session_meter_set(
    state: State<'_, AppState>,
    session: String,
    usage: Option<bh_types::ipc::RequestUsage>,
    throughput: Option<bh_store::StoredThroughput>,
) -> Result<(), ErrorEnvelope> {
    open(&state)?
        .set_meter(&session, usage, throughput)
        .map_err(|error| store_error(&error))
}

#[tauri::command]
pub async fn session_question_clear(
    state: State<'_, AppState>,
    session: String,
) -> Result<(), ErrorEnvelope> {
    open(&state)?
        .set_pending_question(&session, None)
        .map_err(|error| store_error(&error))
}

#[tauri::command]
pub async fn session_list(
    state: State<'_, AppState>,
) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    let store = open(&state)?;
    list(&store, u32::MAX)
}

#[tauri::command]
pub async fn session_deleted_list(
    state: State<'_, AppState>,
) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    open(&state)?
        .list_deleted(LIST_LIMIT)
        .map_err(|error| store_error(&error))
}

#[tauri::command]
pub async fn session_purge(state: State<'_, AppState>, id: String) -> Result<bool, ErrorEnvelope> {
    let store = open(&state)?;
    let (title, stamp) = store
        .trash_entry(&id)
        .ok_or_else(|| invalid("Refresh the trash and try again."))?;
    if state.session_running(&id) {
        return Err(invalid(
            "Stop the response before deleting this conversation.",
        ));
    }
    let answer = rfd::AsyncMessageDialog::new()
        .set_title("Delete permanently?")
        .set_description(format!(
            "Permanently delete \"{title}\" and all its messages?\n\nThis cannot be undone."
        ))
        .set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        .await;
    if answer != rfd::MessageDialogResult::Yes {
        return Ok(false);
    }
    if state.session_running(&id) {
        return Err(invalid(
            "Stop the response before deleting this conversation.",
        ));
    }
    store.purge(&id, stamp).map_err(|e| store_error(&e))?;
    state.tasks().forget_session(&id);
    crate::checkpoints::forget_session(&id);
    state.messages().forget_session(&id);
    Ok(true)
}

#[tauri::command]
pub async fn session_restore(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    let store = open(&state)?;
    store.restore(&id).map_err(|error| store_error(&error))?;
    state.tasks().restore_session(&id);
    list(&store, u32::try_from(LIST_LIMIT).unwrap_or(200))
}

#[tauri::command]
pub async fn session_delete(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    if state.session_running(&id) {
        return Err(invalid(
            "Stop the response before deleting this conversation.",
        ));
    }
    let store = open(&state)?;
    let sessions = delete(&store, &id)?;
    state.tasks().forget_session(&id);
    bh_tools::forget_shells(&id).await;
    bh_tools::reset_session(&id);
    crate::context_compaction::forget_summary(&id);
    crate::graphify::forget_session(&id);
    state.messages().forget_session(&id);
    Ok(sessions)
}

#[tauri::command]
pub async fn session_set_project(
    state: State<'_, AppState>,
    id: String,
    project: Option<String>,
) -> Result<SessionView, ErrorEnvelope> {
    let store = open(&state)?;
    let view = bind_project(&store, &state.settings(), &id, project.as_deref())?;
    remember_project(&state, view.project.clone())?;
    Ok(view)
}

#[tauri::command]
pub async fn session_rename(
    state: State<'_, AppState>,
    id: String,
    title: String,
) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    let store = open(&state)?;
    rename(&store, &id, &title)
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RewindPoint {
    pub index: usize,
    pub prompt: String,
    pub files: usize,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RewindOutcome {
    pub prompt: String,
    pub restored: usize,
}

#[tauri::command]
pub async fn rewind_list(
    state: State<'_, AppState>,
    session: String,
) -> Result<Vec<RewindPoint>, ErrorEnvelope> {
    let messages = open(&state)?
        .messages(&session)
        .map_err(|error| store_error(&error))?;
    Ok(points(&messages, &crate::checkpoints::counts(&session)))
}

fn points(messages: &[StoredMessage], counts: &HashMap<usize, usize>) -> Vec<RewindPoint> {
    messages
        .iter()
        .enumerate()
        .filter(|(_, message)| bh_store::is_prompt(message))
        .map(|(index, message)| RewindPoint {
            index,
            prompt: message.text.chars().take(160).collect(),
            files: counts.get(&index).copied().unwrap_or(0),
        })
        .collect()
}

#[tauri::command]
pub async fn rewind_apply(
    state: State<'_, AppState>,
    session: String,
    index: usize,
    mode: String,
) -> Result<RewindOutcome, ErrorEnvelope> {
    if state.session_running(&session) {
        return Err(invalid(
            "Wait for the current response to finish before rewinding.",
        ));
    }
    if !matches!(mode.as_str(), "both" | "conversation" | "code") {
        return Err(invalid("Choose what to rewind."));
    }
    let store = open(&state)?;
    let messages = store
        .messages(&session)
        .map_err(|error| store_error(&error))?;
    let Some(target) = messages
        .get(index)
        .filter(|message| bh_store::is_prompt(message))
    else {
        return Err(invalid("That message is no longer in this conversation."));
    };
    let prompt = target.text.clone();
    let mut restored = 0;
    if mode != "conversation"
        && let Some(root) = crate::commands::project_context(&state, &session).root()
    {
        restored = crate::checkpoints::restore(&session, &root, index);
    }
    if mode != "code" {
        store
            .truncate_messages(&session, index)
            .map_err(|error| store_error(&error))?;
        crate::context_compaction::forget_summary(&session);
        state.seed_session(&session, &messages[..index]);
    }
    bh_tools::reset_session(&session);
    store
        .set_known_files(&session, Vec::new())
        .map_err(|error| store_error(&error))?;
    crate::checkpoints::forget_from(&session, index);
    Ok(RewindOutcome { prompt, restored })
}

#[tauri::command]
pub async fn session_fork(
    state: State<'_, AppState>,
    id: String,
    index: Option<usize>,
) -> Result<SessionView, ErrorEnvelope> {
    let store = open(&state)?;
    let source = load(&store, &id)?;
    let new_id = store.new_session_id();
    let title: String = format!("{} (branch)", source.title)
        .chars()
        .take(TITLE_MAX)
        .collect();
    store
        .fork_session(&id, &new_id, &title, index)
        .map_err(|error| store_error(&error))?;
    let view = load(&store, &new_id)?;
    state.seed_session(&view.id, &view.messages);
    Ok(view)
}

#[tauri::command]
pub async fn session_export(
    state: State<'_, AppState>,
    id: String,
    format: Option<String>,
) -> Result<String, ErrorEnvelope> {
    let (extension, render): (&str, fn(&SessionView) -> String) = match format.as_deref() {
        None | Some("markdown") => ("md", export_markdown),
        Some("html") => ("html", export_html),
        Some("json") => ("json", export_json),
        Some(_) => return Err(invalid("Choose Markdown, HTML or JSON.")),
    };
    let store = open(&state)?;
    let view = load(&store, &id)?;
    let folder = std::env::var_os("USERPROFILE")
        .map(|home| PathBuf::from(home).join("Downloads"))
        .filter(|path| path.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let path = write_export(&folder, &file_stem(&view.title), extension, &render(&view))
        .map_err(|error| invalid(&format!("The conversation could not be saved: {error}")))?;
    Ok(path.display().to_string())
}

#[tauri::command]
pub async fn session_import(
    state: State<'_, AppState>,
    text: String,
) -> Result<SessionView, ErrorEnvelope> {
    let store = open(&state)?;
    let transcript = parse_transcript(&text)?;
    let id = store
        .import_session(&transcript.title, transcript.messages)
        .map_err(|error| store_error(&error))?;
    let view = load(&store, &id)?;
    state.seed_session(&view.id, &view.messages);
    Ok(view)
}

#[tauri::command]
pub async fn session_flag_set(
    state: State<'_, AppState>,
    id: String,
    flag: bh_store::SessionFlag,
    on: bool,
) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    let store = open(&state)?;
    store
        .set_flag(&id, flag, on)
        .map_err(|error| store_error(&error))?;
    list(&store, u32::MAX)
}

#[tauri::command]
pub async fn session_labels_set(
    state: State<'_, AppState>,
    id: String,
    folder: Option<String>,
    tags: Vec<String>,
) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    let store = open(&state)?;
    store
        .set_labels(&id, folder.as_deref(), &tags)
        .map_err(|error| store_error(&error))?;
    list(&store, u32::MAX)
}

#[tauri::command]
pub async fn session_search(
    state: State<'_, AppState>,
    query: String,
) -> Result<Vec<bh_store::SearchHit>, ErrorEnvelope> {
    let store = std::sync::Arc::clone(&open(&state)?);
    tokio::task::spawn_blocking(move || store.search(&query, SEARCH_LIMIT))
        .await
        .map_err(|error| invalid(&error.to_string()))
}

#[tauri::command]
pub async fn activity_report(
    state: State<'_, AppState>,
    session: Option<String>,
    offset_minutes: i64,
) -> Result<bh_store::Activity, ErrorEnvelope> {
    let store = std::sync::Arc::clone(&open(&state)?);
    let offset = offset_minutes.clamp(-1_440, 1_440);
    tokio::task::spawn_blocking(move || {
        let mut report = store.activity(session.as_deref(), offset);
        report.unused_tools = crate::tool_report::unused(&store.tool_usage(None));
        report
    })
    .await
    .map_err(|error| invalid(&error.to_string()))
}

#[tauri::command]
pub async fn project_files(
    state: State<'_, AppState>,
    session: String,
    query: String,
) -> Result<Vec<String>, ErrorEnvelope> {
    let Some(root) = crate::commands::project_context(&state, &session).root() else {
        return Ok(Vec::new());
    };
    tokio::task::spawn_blocking(move || bh_tools::project_files(&root, &query, FILES_LIMIT))
        .await
        .map_err(|error| invalid(&error.to_string()))
}

fn file_stem(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|symbol| {
            if symbol.is_control() || "<>:\"/\\|?*".contains(symbol) {
                ' '
            } else {
                symbol
            }
        })
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned: String = cleaned.chars().take(80).collect();
    let cleaned = cleaned.trim().trim_end_matches('.').to_owned();
    let base = cleaned
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        base.as_str(),
        "CON" | "AUX" | "NUL" | "PRN" | "CONIN$" | "CONOUT$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2"
                    | "3"
                    | "4"
                    | "5"
                    | "6"
                    | "7"
                    | "8"
                    | "9"
                    | "\u{b9}"
                    | "\u{b2}"
                    | "\u{b3}"
            )
        });
    if cleaned.is_empty() {
        "Barry conversation".to_owned()
    } else if reserved {
        format!("_{cleaned}")
    } else {
        cleaned
    }
}

fn write_export(
    folder: &Path,
    stem: &str,
    extension: &str,
    contents: &str,
) -> std::io::Result<PathBuf> {
    use std::io::{ErrorKind, Write as _};
    for index in 1..=u32::MAX {
        let name = if index == 1 {
            format!("{stem}.{extension}")
        } else {
            format!("{stem} ({index}).{extension}")
        };
        let path = folder.join(name);
        match std::fs::File::create_new(&path) {
            Ok(mut file) => {
                if let Err(error) = file
                    .write_all(contents.as_bytes())
                    .and_then(|()| file.sync_all())
                {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        ErrorKind::AlreadyExists,
        "No available export name",
    ))
}

const TRANSCRIPT_FORMAT: &str = "barry-conversation";
const TRANSCRIPT_VERSION: u32 = 1;
const MAX_IMPORT_BYTES: usize = 64 * 1024 * 1024;
const MAX_IMPORT_MESSAGES: usize = 20_000;

#[derive(serde::Serialize, serde::Deserialize)]
struct Transcript {
    format: String,
    version: u32,
    title: String,
    messages: Vec<bh_store::StoredMessage>,
}

fn export_json(view: &SessionView) -> String {
    let transcript = Transcript {
        format: TRANSCRIPT_FORMAT.to_owned(),
        version: TRANSCRIPT_VERSION,
        title: view.title.clone(),
        messages: view.messages.clone(),
    };
    serde_json::to_string_pretty(&transcript).unwrap_or_default()
}

fn parse_transcript(text: &str) -> Result<Transcript, ErrorEnvelope> {
    if text.len() > MAX_IMPORT_BYTES {
        return Err(invalid("The file is too large. The limit is 64 MB."));
    }
    let mut transcript: Transcript = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|_| invalid("This is not a conversation that Barry exported as JSON."))?;
    if transcript.format != TRANSCRIPT_FORMAT {
        return Err(invalid(
            "This is not a conversation that Barry exported as JSON.",
        ));
    }
    if transcript.version > TRANSCRIPT_VERSION {
        return Err(invalid(
            "A newer version of Barry made this file. Update Barry and try again.",
        ));
    }
    if transcript.messages.is_empty() || transcript.messages.len() > MAX_IMPORT_MESSAGES {
        return Err(invalid("The file must hold between 1 and 20,000 messages."));
    }
    if transcript
        .messages
        .iter()
        .any(|message| !matches!(message.role.as_str(), "user" | "assistant"))
    {
        return Err(invalid("The file holds a message from an unknown sender."));
    }
    transcript.title = transcript.title.trim().chars().take(TITLE_MAX).collect();
    if transcript.title.is_empty() {
        "Imported conversation".clone_into(&mut transcript.title);
    }
    Ok(transcript)
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn export_html(view: &SessionView) -> String {
    use std::fmt::Write as _;
    let title = escape_html(&view.title);
    let mut out = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width\">\n<title>{title}</title>\n<style>:root{{color-scheme:light dark}}body{{max-width:50rem;margin:2rem auto;padding:0 1rem;font:16px/1.6 system-ui,sans-serif}}section{{margin-block:1.5rem;padding:1rem;border:1px solid #8886;border-radius:.5rem}}h2{{margin:0 0 .5rem;font-size:1rem}}pre{{margin:0;font:inherit;white-space:pre-wrap;overflow-wrap:anywhere}}.tools{{opacity:.7;font-size:.85rem}}</style>\n</head>\n<body>\n<h1>{title}</h1>\n"
    );
    for (heading, text, tools) in exported(view) {
        let _ = writeln!(
            out,
            "<section><h2>{heading}</h2><pre>{}</pre>{}</section>",
            escape_html(text),
            if tools.is_empty() {
                String::new()
            } else {
                format!(
                    "<p class=\"tools\">Tools used: {}</p>",
                    escape_html(&tools.join(", "))
                )
            }
        );
    }
    out.push_str("</body>\n</html>\n");
    out
}

fn exported(view: &SessionView) -> impl Iterator<Item = (&'static str, &str, Vec<&str>)> {
    view.messages.iter().filter_map(|message| {
        let tools: Vec<&str> = message
            .blocks
            .iter()
            .flatten()
            .filter_map(|block| match block {
                bh_types::ContentBlock::ToolUse(call) => Some(call.name.as_str()),
                _ => None,
            })
            .collect();
        let text = message.text.trim();
        let heading = if message.role == "assistant" {
            "Barry"
        } else {
            "You"
        };
        (!text.is_empty() || !tools.is_empty()).then_some((heading, text, tools))
    })
}

fn export_markdown(view: &SessionView) -> String {
    use std::fmt::Write as _;
    let mut out = format!("# {}\n", view.title);
    for (heading, text, tools) in exported(view) {
        let _ = write!(out, "\n## {heading}\n\n{text}\n");
        if !tools.is_empty() {
            let _ = write!(out, "\n_Tools used: {}_\n", tools.join(", "));
        }
    }
    out
}

fn rename(store: &Store, id: &str, title: &str) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    let title: String = title.trim().chars().take(TITLE_MAX).collect();
    if title.is_empty() {
        return Err(invalid("A session name cannot be empty."));
    }
    store
        .rename_session(id, &title)
        .map_err(|error| store_error(&error))?;
    list(store, u32::try_from(LIST_LIMIT).unwrap_or(200))
}

fn remember_project(state: &AppState, project: Option<String>) -> Result<(), ErrorEnvelope> {
    let mut settings = state.settings();
    if settings.active_project == project {
        return Ok(());
    }
    settings.active_project = project;
    state.replace_settings(settings)
}

pub(crate) fn open(state: &AppState) -> Result<std::sync::Arc<Store>, ErrorEnvelope> {
    state.history().cloned().ok_or_else(|| {
        invalid(
            state
                .history_error()
                .unwrap_or("The session store is not available. Restart Barry."),
        )
    })
}

pub fn create(
    store: &Store,
    settings: &Settings,
    project: Option<&str>,
) -> Result<SessionView, ErrorEnvelope> {
    let project = match project {
        Some(id) => Some(known_project(settings, id)?.id.clone()),
        None => settings
            .active_project
            .as_deref()
            .and_then(|id| known_project(settings, id).ok())
            .map(|entry| entry.id.clone()),
    };
    let id = store
        .open_empty_session(project.as_deref())
        .map_err(|error| store_error(&error))?;
    load(store, &id)
}

pub fn load(store: &Store, id: &str) -> Result<SessionView, ErrorEnvelope> {
    store
        .view(id)
        .map_err(|error| store_error(&error))?
        .ok_or_else(|| invalid("This conversation no longer exists. Open a new one."))
}

pub fn list(store: &Store, limit: u32) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    let limit = usize::try_from(limit)
        .unwrap_or(LIST_LIMIT)
        .clamp(1, LIST_LIMIT);
    store.list(limit).map_err(|error| store_error(&error))
}

pub fn delete(store: &Store, id: &str) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    store.delete(id).map_err(|error| store_error(&error))?;
    list(store, u32::try_from(LIST_LIMIT).unwrap_or(200))
}

pub fn bind_project(
    store: &Store,
    settings: &Settings,
    id: &str,
    project: Option<&str>,
) -> Result<SessionView, ErrorEnvelope> {
    let project = match project {
        Some(project) => Some(known_project(settings, project)?.id.clone()),
        None => None,
    };
    store
        .set_project(id, project.as_deref())
        .map_err(|error| match &error {
            StoreError::Query(_) => invalid("This conversation no longer exists. Open a new one."),
            StoreError::Open(_) | StoreError::InUse | StoreError::TooNew(_) => store_error(&error),
        })?;
    load(store, id)
}

fn known_project<'a>(settings: &'a Settings, id: &str) -> Result<&'a ProjectEntry, ErrorEnvelope> {
    let entry = settings
        .projects
        .iter()
        .find(|project| project.id == id)
        .ok_or_else(|| invalid("That project is not in the list. Add it again."))?;
    if !Path::new(&entry.path).is_dir() {
        return Err(invalid(
            "That project folder cannot be read. Pick it again from Projects.",
        ));
    }
    Ok(entry)
}

fn store_error(error: &StoreError) -> ErrorEnvelope {
    envelope(
        ErrorCode::Internal,
        format!("The session store rejected the request: {error}"),
    )
}

fn invalid(message: &str) -> ErrorEnvelope {
    envelope(ErrorCode::InvalidRequest, message)
}

fn envelope(code: ErrorCode, message: impl Into<String>) -> ErrorEnvelope {
    ErrorEnvelope {
        code,
        message: message.into(),
        retryable: false,
        user_action: code.user_action(),
        request_id: None,
        correlation_id: "session".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use bh_config::{ProjectEntry, Settings};
    use bh_store::Store;

    use super::{ProjectContext, adopt, bind_project, create, delete, list, load, turn_project};

    fn scratch() -> crate::test_dir::TestDir {
        crate::test_dir::TestDir::new("bh-sessions-test")
    }

    fn settings_with_project(folder: &std::path::Path) -> Settings {
        let mut settings = Settings::default();
        settings.projects.push(ProjectEntry {
            id: "p-1".to_owned(),
            name: "Project one".to_owned(),
            path: folder.display().to_string(),
        });
        settings
    }

    #[test]
    fn only_written_messages_can_be_rewound_to() {
        let message = |role: &str, text: &str| bh_store::StoredMessage {
            role: role.to_owned(),
            text: text.to_owned(),
            blocks: None,
            at: None,
        };
        let result = bh_store::StoredMessage {
            blocks: Some(vec![bh_types::ContentBlock::ToolResult(
                bh_types::ToolResultBlock {
                    call_id: bh_types::ToolCallId::new("a".to_owned()),
                    content: vec![bh_types::ToolResultPart::Text {
                        text: "one".to_owned(),
                    }],
                    is_error: false,
                },
            )]),
            ..message("user", "")
        };
        let messages = [
            message("user", "First"),
            message("assistant", "Reading"),
            result,
            message("user", "Tool results follow. Data"),
            message("user", "Second"),
        ];
        let counts = std::collections::HashMap::from([(4, 2)]);
        let found: Vec<(usize, String, usize)> = super::points(&messages, &counts)
            .into_iter()
            .map(|point| (point.index, point.prompt, point.files))
            .collect();
        assert_eq!(
            found,
            [(0, "First".to_owned(), 0), (4, "Second".to_owned(), 2)]
        );
    }

    #[test]
    fn an_exported_conversation_lists_both_sides_and_the_tools_used() {
        let view = bh_store::SessionView {
            id: "s-1".to_owned(),
            title: "Fix the build".to_owned(),
            project: None,
            messages: vec![
                bh_store::StoredMessage {
                    role: "user".to_owned(),
                    text: "Why does it fail?".to_owned(),
                    blocks: None,
                    at: None,
                },
                bh_store::StoredMessage {
                    role: "assistant".to_owned(),
                    text: "A missing import.".to_owned(),
                    blocks: Some(vec![bh_types::ContentBlock::ToolUse(
                        bh_types::ToolUseBlock {
                            call_id: bh_types::ToolCallId::new("c1".to_owned()),
                            name: "read_file".to_owned(),
                            arguments: bh_types::JsonText::new("{}".to_owned()).unwrap(),
                            provider_item_id: None,
                        },
                    )]),
                    at: None,
                },
            ],
            usage: None,
            throughput: None,
            pending_question: None,
            inbox: Vec::new(),
        };
        let text = super::export_markdown(&view);
        assert!(text.starts_with("# Fix the build\n"));
        assert!(text.contains("## You\n\nWhy does it fail?"));
        assert!(text.contains("## Barry\n\nA missing import."));
        assert!(text.contains("_Tools used: read_file_"));
    }

    #[test]
    fn a_json_export_comes_back_the_same_and_other_files_are_refused() {
        let view = bh_store::SessionView {
            id: "s-1".to_owned(),
            title: "A <b> & c".to_owned(),
            project: None,
            messages: vec![bh_store::StoredMessage {
                role: "user".to_owned(),
                text: "1 < 2".to_owned(),
                blocks: None,
                at: Some(7),
            }],
            usage: None,
            throughput: None,
            pending_question: None,
            inbox: Vec::new(),
        };
        let json = super::export_json(&view);
        let back = super::parse_transcript(&json).unwrap();
        assert_eq!(back.title, view.title);
        assert_eq!(back.messages[0].text, "1 < 2");
        assert_eq!(back.messages[0].at, Some(7));
        for wrong in [
            "{}".to_owned(),
            json.replace("barry-conversation", "other"),
            json.replace("\"version\": 1", "\"version\": 99"),
            json.replace("\"user\"", "\"system\""),
        ] {
            assert!(super::parse_transcript(&wrong).is_err());
        }
        let html = super::export_html(&view);
        assert!(html.contains("<title>A &lt;b&gt; &amp; c</title>"));
        assert!(html.contains("<pre>1 &lt; 2</pre>"));
    }

    #[test]
    fn an_export_file_name_is_safe_and_never_overwrites() {
        assert_eq!(super::file_stem("What is a/b: c?"), "What is a b c");
        assert_eq!(super::file_stem("   "), "Barry conversation");
        let folder = std::env::temp_dir().join(format!("bh-export-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(super::file_stem("nul.txt"), "_nul.txt");
        assert_eq!(super::file_stem("COM1"), "_COM1");
        let first = super::write_export(&folder, "Chat", "md", "first").unwrap();
        let second = super::write_export(&folder, "Chat", "md", "second").unwrap();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "first");
        assert_ne!(first, second);
        assert!(second.to_string_lossy().contains("Chat (2).md"));
        std::fs::remove_dir_all(folder).ok();
    }

    #[test]
    fn a_new_session_is_readable_before_the_first_message() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        let folder = std::env::temp_dir();
        let settings = settings_with_project(&folder);
        let created = create(&store, &settings, Some("p-1")).unwrap();
        let loaded = load(&store, &created.id).unwrap();
        assert_eq!(loaded.id, created.id);
        assert!(loaded.messages.is_empty());
        assert_eq!(loaded.project.as_deref(), Some("p-1"));
    }

    #[test]
    fn the_session_list_does_not_hide_entries_after_two_hundred() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        for number in 0..201 {
            store
                .create_session(&format!("s-{number}"), "Session", None)
                .unwrap();
        }
        assert_eq!(list(&store, u32::MAX).unwrap().len(), 201);
        drop(store);
    }

    #[test]
    fn a_second_new_session_reuses_the_empty_one() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        let settings = settings_with_project(&std::env::temp_dir());
        let first = create(&store, &settings, Some("p-1")).unwrap();
        let again = create(&store, &settings, Some("p-1")).unwrap();
        assert_eq!(first.id, again.id);
        store
            .append_turn(&first.id, "First", "hi", "hello")
            .unwrap();
        let third = create(&store, &settings, Some("p-1")).unwrap();
        assert_ne!(third.id, first.id);
        assert_eq!(list(&store, 10).unwrap().len(), 2);
    }

    #[test]
    fn loading_an_unknown_session_is_an_invalid_request() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        let error = load(&store, "s-missing").unwrap_err();
        assert!(error.message.contains("no longer exists"));
    }

    #[test]
    fn binding_an_unknown_project_is_refused() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        let folder = std::env::temp_dir();
        let settings = settings_with_project(&folder);
        let created = create(&store, &settings, None).unwrap();
        assert!(bind_project(&store, &settings, &created.id, Some("nope")).is_err());
    }

    #[test]
    fn a_deleted_session_leaves_the_list() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        let folder = std::env::temp_dir();
        let settings = settings_with_project(&folder);
        let created = create(&store, &settings, None).unwrap();
        assert_eq!(list(&store, 10).unwrap().len(), 1);
        let remaining = delete(&store, &created.id).unwrap();
        assert_eq!(remaining, Vec::new());
    }

    #[test]
    fn an_unbound_session_uses_the_active_project_and_remembers_it() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        let folder = std::env::temp_dir();
        let mut settings = settings_with_project(&folder);
        settings.active_project = Some("p-1".to_owned());
        store.create_session("s-1", "Old", None).unwrap();
        let root = turn_project(&store, &settings, "s-1").root().unwrap();
        assert_eq!(root, std::path::PathBuf::from(folder.display().to_string()));
        assert_eq!(
            store.view("s-1").unwrap().unwrap().project.as_deref(),
            Some("p-1")
        );
    }

    #[test]
    fn a_session_is_named_after_its_first_message() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        let settings = Settings::default();
        let created = create(&store, &settings, None).unwrap();
        store
            .append_message(
                &created.id,
                "Fix the parser",
                "user",
                "Fix the parser",
                None,
            )
            .unwrap();
        assert_eq!(load(&store, &created.id).unwrap().title, "Fix the parser");
    }

    #[test]
    fn choosing_no_project_survives_the_next_turn() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        let folder = std::env::temp_dir();
        let mut settings = settings_with_project(&folder);
        settings.active_project = Some("p-1".to_owned());
        let created = create(&store, &settings, None).unwrap();
        bind_project(&store, &settings, &created.id, None).unwrap();
        assert_eq!(
            turn_project(&store, &settings, &created.id),
            ProjectContext::Absent
        );
        assert_eq!(load(&store, &created.id).unwrap().project, None);
    }

    #[test]
    fn a_session_whose_project_was_removed_does_not_move_to_another() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        let folder = std::env::temp_dir();
        let mut settings = Settings::default();
        settings.projects.push(ProjectEntry {
            id: "p-2".to_owned(),
            name: "Other".to_owned(),
            path: folder.display().to_string(),
        });
        settings.active_project = Some("p-2".to_owned());
        store.create_session("s-1", "Bound", Some("p-1")).unwrap();
        assert_eq!(
            turn_project(&store, &settings, "s-1"),
            ProjectContext::Absent
        );
        assert_eq!(
            store.view("s-1").unwrap().unwrap().project.as_deref(),
            Some("p-1")
        );
    }

    #[test]
    fn opening_an_unbound_session_adopts_the_active_project() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        let folder = std::env::temp_dir();
        let mut settings = settings_with_project(&folder);
        store.create_session("s-1", "", None).unwrap();
        adopt(&store, &settings, "s-1");
        assert_eq!(load(&store, "s-1").unwrap().project, None);
        settings.active_project = Some("p-1".to_owned());
        adopt(&store, &settings, "s-1");
        assert_eq!(load(&store, "s-1").unwrap().project.as_deref(), Some("p-1"));
    }

    #[test]
    fn a_project_whose_folder_is_gone_is_reported_with_its_name() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        let gone = std::env::temp_dir().join(format!("bh-gone-{}", std::process::id()));
        let settings = settings_with_project(&gone);
        store.create_session("s-1", "", Some("p-1")).unwrap();
        match turn_project(&store, &settings, "s-1") {
            ProjectContext::Unreadable(entry) => assert_eq!(entry.name, "Project one"),
            other => panic!("expected an unreadable project, got {other:?}"),
        }
    }

    #[test]
    fn a_bound_session_keeps_its_own_project() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        let first = std::env::temp_dir();
        let second = std::env::temp_dir().join("bh-second-project");
        std::fs::create_dir_all(&second).unwrap();
        let mut settings = Settings::default();
        settings.projects.push(ProjectEntry {
            id: "p-1".to_owned(),
            name: "First".to_owned(),
            path: first.display().to_string(),
        });
        settings.projects.push(ProjectEntry {
            id: "p-2".to_owned(),
            name: "Second".to_owned(),
            path: second.display().to_string(),
        });
        settings.active_project = Some("p-2".to_owned());
        store.create_session("s-1", "Bound", Some("p-1")).unwrap();
        let root = turn_project(&store, &settings, "s-1").root().unwrap();
        assert_eq!(root, first);
        std::fs::remove_dir_all(second).ok();
    }
}
