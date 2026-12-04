#![allow(clippy::needless_pass_by_value, clippy::unused_async)]

use std::path::{Path, PathBuf};

use bh_config::{ProjectEntry, Settings};
use bh_store::{SessionSummary, SessionView, Store, StoreError};
use bh_types::{ErrorCode, ipc::ErrorEnvelope};
use tauri::State;

use crate::commands::AppState;

pub const LIST_LIMIT: usize = u32::MAX as usize;
const TITLE_MAX: usize = 120;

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
pub async fn session_restore(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    let store = open(&state)?;
    store.restore(&id).map_err(|error| store_error(&error))?;
    list(&store, u32::try_from(LIST_LIMIT).unwrap_or(200))
}

#[tauri::command]
pub async fn session_delete(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    let store = open(&state)?;
    let sessions = delete(&store, &id)?;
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

fn open(state: &AppState) -> Result<std::sync::Arc<Store>, ErrorEnvelope> {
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
    if let Some(existing) = empty_session(store, project.as_deref())? {
        return load(store, &existing);
    }
    let id = store.new_session_id();
    store
        .create_session(&id, "New session", project.as_deref())
        .map_err(|error| store_error(&error))?;
    load(store, &id)
}

fn empty_session(store: &Store, project: Option<&str>) -> Result<Option<String>, ErrorEnvelope> {
    for summary in list(store, u32::try_from(LIST_LIMIT).unwrap_or(200))? {
        if summary.project.as_deref() != project {
            continue;
        }
        if load(store, &summary.id)?.messages.is_empty() {
            return Ok(Some(summary.id));
        }
    }
    Ok(None)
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
