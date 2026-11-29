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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    messages: Vec<StoredMessage>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Data {
    #[serde(default)]
    sessions: Vec<Session>,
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
        let data = match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Data::default(),
            Err(error) => return Err(StoreError::Open(error.to_string())),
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
        data.sessions.push(Session {
            id: id.to_owned(),
            title: title.to_owned(),
            created_at: now,
            updated_at: now,
            project: project.map(str::to_owned),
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
        let entry = &mut data.sessions[index];
        if entry.title.is_empty() {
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
        let Some(entry) = data.sessions.iter_mut().find(|entry| entry.id == session) else {
            return Err(StoreError::Query(format!(
                "the session store has no session {session}"
            )));
        };
        entry.project = project.map(str::to_owned);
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
        let mut summaries: Vec<SessionSummary> = data
            .sessions
            .iter()
            .map(|entry| SessionSummary {
                id: entry.id.clone(),
                title: entry.title.clone(),
                updated_at: entry.updated_at,
                project: entry.project.clone(),
            })
            .collect();
        summaries.sort_by_key(|summary| std::cmp::Reverse(summary.updated_at));
        summaries.truncate(limit);
        Ok(summaries)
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
        project: None,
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

    #[test]
    fn setting_the_project_of_an_unknown_session_fails() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        assert!(store.set_project("s-missing", Some("p")).is_err());
        std::fs::remove_file(path).ok();
    }
}
