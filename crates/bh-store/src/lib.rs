use std::{
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use bh_types::ContentBlock;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredMessage {
    pub role: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocks: Option<Vec<ContentBlock>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionView {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub messages: Vec<StoredMessage>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Session {
    id: String,
    title: String,
    created_at: i64,
    updated_at: i64,
    #[serde(default)]
    change: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    detached: bool,
    messages: Vec<StoredMessage>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Data {
    #[serde(default)]
    sessions: Vec<Session>,
    #[serde(default)]
    changes: u64,
}

impl Data {
    fn next_change(&mut self) -> u64 {
        self.changes += 1;
        self.changes
    }
}

#[derive(Debug)]
pub enum StoreError {
    Open(String),
    Query(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open(message) => {
                write!(formatter, "the session file could not be opened: {message}")
            }
            Self::Query(message) => {
                write!(formatter, "the session file rejected a change: {message}")
            }
        }
    }
}

impl std::error::Error for StoreError {}

pub struct Store {
    path: PathBuf,
    data: Mutex<Data>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)
                .map_err(|error| StoreError::Open(error.to_string()))?;
        }
        let data = match std::fs::read(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Data::default(),
            Err(_) => {
                set_aside(path, None)?;
                Data::default()
            }
            Ok(bytes) => {
                if let Ok(data) = serde_json::from_slice(&bytes) {
                    data
                } else {
                    set_aside(path, Some(&bytes))?;
                    Data::default()
                }
            }
        };
        Ok(Self {
            path: path.to_path_buf(),
            data: Mutex::new(data),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn persist(&self, data: &Data) -> Result<(), StoreError> {
        let text = serde_json::to_string_pretty(data)
            .map_err(|error| StoreError::Query(error.to_string()))?;
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, text).map_err(|error| StoreError::Query(error.to_string()))?;
        std::fs::rename(&temporary, &self.path)
            .map_err(|error| StoreError::Query(error.to_string()))
    }

    pub fn new_session_id(&self) -> String {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("s-{}-{count}", now())
    }

    pub fn create_session(
        &self,
        id: &str,
        title: &str,
        project: Option<&str>,
    ) -> Result<(), StoreError> {
        let now = now();
        let mut data = self.lock();
        if data.sessions.iter().any(|entry| entry.id == id) {
            return Ok(());
        }
        let change = data.next_change();
        data.sessions.push(Session {
            id: id.to_owned(),
            title: title.to_owned(),
            created_at: now,
            updated_at: now,
            change,
            project: project.map(str::to_owned),
            detached: false,
            messages: Vec::new(),
        });
        self.persist(&data)
    }

    pub fn append_message(
        &self,
        session: &str,
        title: &str,
        role: &str,
        text: &str,
        blocks: Option<Vec<ContentBlock>>,
    ) -> Result<(), StoreError> {
        let now = now();
        let mut data = self.lock();
        let index = entry_index(&mut data, session, title, now);
        let change = data.next_change();
        let entry = &mut data.sessions[index];
        entry.change = change;
        if entry.messages.is_empty() || entry.title.is_empty() {
            title.clone_into(&mut entry.title);
        }
        entry.updated_at = now;
        entry.messages.push(StoredMessage {
            role: role.to_owned(),
            text: text.to_owned(),
            blocks,
        });
        self.persist(&data)
    }

    pub fn append_turn(
        &self,
        session: &str,
        title: &str,
        user: &str,
        assistant: &str,
    ) -> Result<(), StoreError> {
        self.append_message(session, title, "user", user, None)?;
        self.append_message(session, title, "assistant", assistant, None)
    }

    pub fn set_project(&self, session: &str, project: Option<&str>) -> Result<(), StoreError> {
        let mut data = self.lock();
        let change = data.next_change();
        let Some(entry) = data.sessions.iter_mut().find(|entry| entry.id == session) else {
            return Err(StoreError::Query(format!(
                "the session store has no session {session}"
            )));
        };
        entry.change = change;
        entry.project = project.map(str::to_owned);
        entry.detached = project.is_none();
        entry.updated_at = now();
        self.persist(&data)
    }

    pub fn adopt_project(&self, session: &str, project: &str) -> Result<bool, StoreError> {
        let mut data = self.lock();
        let Some(entry) = data.sessions.iter_mut().find(|entry| entry.id == session) else {
            return Ok(false);
        };
        if entry.project.is_some() || entry.detached {
            return Ok(false);
        }
        entry.project = Some(project.to_owned());
        self.persist(&data)?;
        Ok(true)
    }

    pub fn rename_session(&self, session: &str, title: &str) -> Result<(), StoreError> {
        let mut data = self.lock();
        let change = data.next_change();
        let Some(entry) = data.sessions.iter_mut().find(|entry| entry.id == session) else {
            return Err(StoreError::Query(format!(
                "the session store has no session {session}"
            )));
        };
        entry.change = change;
        title.clone_into(&mut entry.title);
        entry.updated_at = now();
        self.persist(&data)
    }

    pub fn view(&self, session: &str) -> Result<Option<SessionView>, StoreError> {
        let data = self.lock();
        Ok(data
            .sessions
            .iter()
            .find(|entry| entry.id == session)
            .map(|entry| SessionView {
                id: entry.id.clone(),
                title: entry.title.clone(),
                project: entry.project.clone(),
                messages: entry.messages.clone(),
            }))
    }

    pub fn list(&self, limit: usize) -> Result<Vec<SessionSummary>, StoreError> {
        let data = self.lock();
        let mut entries: Vec<&Session> = data.sessions.iter().rev().collect();
        entries.sort_by_key(|entry| std::cmp::Reverse((entry.updated_at, entry.change)));
        Ok(entries
            .into_iter()
            .take(limit)
            .map(|entry| SessionSummary {
                id: entry.id.clone(),
                title: entry.title.clone(),
                updated_at: entry.updated_at,
                project: entry.project.clone(),
            })
            .collect())
    }

    pub fn messages(&self, session: &str) -> Result<Vec<StoredMessage>, StoreError> {
        let data = self.lock();
        Ok(data
            .sessions
            .iter()
            .find(|entry| entry.id == session)
            .map_or_else(Vec::new, |entry| entry.messages.clone()))
    }

    pub fn delete(&self, session: &str) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.sessions.retain(|entry| entry.id != session);
        self.persist(&data)
    }
}

fn set_aside(path: &Path, bytes: Option<&[u8]>) -> Result<(), StoreError> {
    let kept = path.with_extension(format!("unreadable-{}.json", now()));
    if std::fs::rename(path, &kept).is_err() {
        let bytes = bytes.ok_or_else(|| {
            StoreError::Open("the session file cannot be read or set aside".to_owned())
        })?;
        std::fs::write(&kept, bytes).map_err(|error| StoreError::Open(error.to_string()))?;
    }
    tracing::warn!(
        kept = %kept.display(),
        "the session file could not be read and was set aside"
    );
    Ok(())
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(0))
}

fn entry_index(data: &mut Data, session: &str, title: &str, now: i64) -> usize {
    if let Some(index) = data.sessions.iter().position(|entry| entry.id == session) {
        return index;
    }
    data.sessions.push(Session {
        id: session.to_owned(),
        title: title.to_owned(),
        created_at: now,
        updated_at: now,
        change: 0,
        project: None,
        detached: false,
        messages: Vec::new(),
    });
    data.sessions.len() - 1
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    use bh_types::{ContentBlock, TextBlock};

    use super::Store;

    fn scratch() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "bh-store-test-{}-{}.json",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        std::env::temp_dir().join(name)
    }

    fn text_block(text: &str) -> ContentBlock {
        ContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })
    }

    #[test]
    fn a_renamed_session_keeps_its_messages_and_changes_the_title() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "First", None).unwrap();
        store
            .append_message("s-1", "First", "user", "hi", None)
            .unwrap();
        store.rename_session("s-1", "Renamed").unwrap();
        let view = store.view("s-1").unwrap().unwrap();
        assert_eq!(view.title, "Renamed");
        assert_eq!(view.messages.len(), 1);
        let summaries = store.list(10).unwrap();
        assert_eq!(summaries[0].title, "Renamed");
        assert!(store.rename_session("s-404", "Name").is_err());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_session_keeps_its_project_and_blocks() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store
            .create_session("s-1", "First", Some("project-1"))
            .unwrap();
        store
            .append_message("s-1", "First", "user", "hi", None)
            .unwrap();
        store
            .append_message(
                "s-1",
                "First",
                "assistant",
                "hello",
                Some(vec![text_block("hello")]),
            )
            .unwrap();
        let view = store.view("s-1").unwrap().unwrap();
        assert_eq!(view.project.as_deref(), Some("project-1"));
        assert_eq!(view.messages.len(), 2);
        let blocks = view.messages[1].blocks.as_deref().unwrap();
        assert_eq!(blocks.len(), 1);
        assert!(matches!(&blocks[0], ContentBlock::Text(text) if text.text == "hello"));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn an_old_session_without_blocks_still_reads() {
        let path = scratch();
        let legacy = r#"{"sessions":[{"id":"s-old","title":"Old","created_at":1,"updated_at":2,"messages":[{"role":"user","text":"legacy"}]}]}"#;
        std::fs::write(&path, legacy).unwrap();
        let store = Store::open(&path).unwrap();
        let view = store.view("s-old").unwrap().unwrap();
        assert_eq!(view.messages.len(), 1);
        assert_eq!(view.messages[0].role, "user");
        assert_eq!(view.messages[0].text, "legacy");
        assert!(view.messages[0].blocks.is_none());
        assert_eq!(store.list(10).unwrap()[0].project, None);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn creating_a_session_twice_keeps_one_record() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "First", None).unwrap();
        store.create_session("s-1", "Second", Some("p")).unwrap();
        assert_eq!(store.list(10).unwrap().len(), 1);
        assert_eq!(store.view("s-1").unwrap().unwrap().title, "First");
        std::fs::remove_file(path).ok();
    }

    fn kept_beside(path: &std::path::Path) -> Vec<PathBuf> {
        let prefix = format!(
            "{}.unreadable-",
            path.file_stem().unwrap().to_string_lossy()
        );
        std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|candidate| {
                candidate
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(&prefix))
            })
            .collect()
    }

    #[test]
    fn an_unreadable_file_is_kept_aside_instead_of_overwritten() {
        let path = scratch();
        std::fs::write(&path, "{ not json").unwrap();
        let store = Store::open(&path).unwrap();
        assert_eq!(store.list(10).unwrap(), Vec::new());
        store.create_session("s-1", "New", None).unwrap();
        let kept = kept_beside(&path);
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), "{ not json");
        std::fs::remove_file(&kept[0]).ok();
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_session_file_that_is_not_utf8_is_kept_byte_for_byte() {
        let path = scratch();
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "{\"sessions\":[]}".encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        std::fs::write(&path, &bytes).unwrap();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "", None).unwrap();
        let kept = kept_beside(&path);
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read(&kept[0]).unwrap(), bytes);
        std::fs::remove_file(&kept[0]).ok();
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_changed_session_lists_before_one_created_later() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-old", "", None).unwrap();
        store.create_session("s-new", "", None).unwrap();
        store
            .append_message("s-old", "Old", "user", "again", None)
            .unwrap();
        assert_eq!(store.list(10).unwrap()[0].id, "s-old");
        store.set_project("s-new", Some("p")).unwrap();
        let reopened = Store::open(&path).unwrap();
        assert_eq!(reopened.list(10).unwrap()[0].id, "s-new");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn sessions_changed_in_the_same_second_list_the_newest_first() {
        let path = scratch();
        let tied = r#"{"sessions":[{"id":"s-old","title":"Old","created_at":5,"updated_at":5,"messages":[]},{"id":"s-new","title":"New","created_at":5,"updated_at":5,"messages":[]}]}"#;
        std::fs::write(&path, tied).unwrap();
        let store = Store::open(&path).unwrap();
        assert_eq!(store.list(10).unwrap()[0].id, "s-new");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn only_an_unbound_session_adopts_a_project() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-free", "", None).unwrap();
        store.create_session("s-bound", "", Some("p-1")).unwrap();
        store.create_session("s-none", "", Some("p-1")).unwrap();
        store.set_project("s-none", None).unwrap();
        assert!(store.adopt_project("s-free", "p-2").unwrap());
        assert!(!store.adopt_project("s-bound", "p-2").unwrap());
        assert!(!store.adopt_project("s-none", "p-2").unwrap());
        assert!(!store.adopt_project("s-missing", "p-2").unwrap());
        let reopened = Store::open(&path).unwrap();
        let project = |id: &str| reopened.view(id).unwrap().unwrap().project;
        assert_eq!(project("s-free").as_deref(), Some("p-2"));
        assert_eq!(project("s-bound").as_deref(), Some("p-1"));
        assert_eq!(project("s-none"), None);
        assert!(!reopened.adopt_project("s-none", "p-2").unwrap());
        store.set_project("s-none", Some("p-3")).unwrap();
        assert_eq!(
            store.view("s-none").unwrap().unwrap().project.as_deref(),
            Some("p-3")
        );
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn setting_the_project_of_an_unknown_session_fails() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        assert!(store.set_project("s-missing", Some("p")).is_err());
        std::fs::remove_file(path).ok();
    }
}
