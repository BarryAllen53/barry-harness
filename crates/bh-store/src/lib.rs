use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use bh_types::{
    ContentBlock, ToolResultPart,
    ipc::{AgentMessage, QuestionPrompt, RequestUsage, SessionTotals},
};

mod database;
mod report;
use database::Found;
pub use report::{
    ActiveDay, Activity, ConversationCost, ConversationTokens, SearchHit, Tally, ToolCount,
    ToolUse, WeekSpend, is_prompt,
};

const MAX_INBOX_MESSAGES: usize = 32;

pub fn has_tool_images(blocks: &[ContentBlock]) -> bool {
    blocks.iter().any(|block| {
        matches!(block, ContentBlock::ToolResult(result)
        if result.content.iter().any(|part| matches!(part, ToolResultPart::Image(_))))
    })
}

pub fn trim_tool_images<'a>(
    messages: impl DoubleEndedIterator<Item = &'a mut Vec<ContentBlock>>,
) -> bool {
    let mut remaining_images = 3;
    let mut remaining_bytes = 6 * 1024 * 1024;
    let mut changed = false;
    for blocks in messages.rev() {
        for block in blocks.iter_mut().rev() {
            let ContentBlock::ToolResult(result) = block else {
                continue;
            };
            for part in result.content.iter_mut().rev() {
                let ToolResultPart::Image(image) = part else {
                    continue;
                };
                if remaining_images > 0 && image.data.len() <= remaining_bytes {
                    remaining_images -= 1;
                    remaining_bytes -= image.data.len();
                } else {
                    *part = ToolResultPart::Text {
                        text: "[Tool image removed to limit conversation size.]".to_owned(),
                    };
                    changed = true;
                }
            }
        }
    }
    changed
}

fn trim_stored_images(messages: &mut [Arc<StoredMessage>]) -> bool {
    trim_tool_images(
        messages
            .iter_mut()
            .filter(|message| message.blocks.as_deref().is_some_and(has_tool_images))
            .filter_map(|message| Arc::make_mut(message).blocks.as_mut()),
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingQuestion {
    pub call_id: String,
    pub questions: Vec<QuestionPrompt>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredThroughput {
    pub tokens: u64,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub updated_at: i64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub message_count: usize,
    #[serde(default)]
    pub user_messages: usize,
    #[serde(default)]
    pub assistant_messages: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredMessage {
    pub role: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocks: Option<Vec<ContentBlock>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionFlag {
    Pinned,
    Archived,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionView {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub messages: Vec<StoredMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<RequestUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub throughput: Option<StoredThroughput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_question: Option<PendingQuestion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inbox: Vec<AgentMessage>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleSource {
    #[default]
    Auto,
    User,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Session {
    id: String,
    title: String,
    #[serde(default)]
    title_source: TitleSource,
    created_at: i64,
    updated_at: i64,
    #[serde(default)]
    change: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    detached: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pinned: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deleted_at: Option<i64>,
    #[serde(default, skip_serializing)]
    messages: Vec<Arc<StoredMessage>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    usage: Option<RequestUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    throughput: Option<StoredThroughput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    goal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_question: Option<PendingQuestion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    inbox: Vec<AgentMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    known_files: Vec<bh_types::KnownFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    totals: Option<SessionTotals>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Data {
    #[serde(default = "version")]
    version: u32,
    #[serde(default)]
    sessions: Vec<Arc<Session>>,
    #[serde(default)]
    changes: u64,
    #[serde(skip)]
    unsaved: BTreeSet<String>,
    #[serde(skip)]
    spent: BTreeMap<i64, u64>,
    #[serde(skip)]
    spent_changed: bool,
}

impl Data {
    fn ensure_writable(&self) -> Result<(), StoreError> {
        if self.version > database::SCHEMA {
            Err(StoreError::TooNew(self.version))
        } else {
            Ok(())
        }
    }

    fn session_mut(&mut self, id: &str) -> Option<&mut Session> {
        self.sessions
            .iter_mut()
            .find(|entry| entry.id == id)
            .map(Arc::make_mut)
    }

    fn spend(&mut self, cost: u64) {
        if cost == 0 {
            return;
        }
        let hour = now().div_euclid(HOUR_SECS);
        self.spent.retain(|at, _| *at > hour - SPENT_HOURS);
        let sum = self.spent.entry(hour).or_default();
        *sum = sum.saturating_add(cost);
        self.spent_changed = true;
    }

    fn next_change(&mut self) -> u64 {
        self.changes += 1;
        self.changes
    }
}

#[derive(Debug)]
pub enum StoreError {
    Open(String),
    Query(String),
    InUse,
    TooNew(u32),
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
            Self::InUse => write!(formatter, "the session file is already in use"),
            Self::TooNew(version) => write!(
                formatter,
                "session file version {version} is newer than this app"
            ),
        }
    }
}

impl std::error::Error for StoreError {}

pub struct Store {
    path: PathBuf,
    data: Mutex<Data>,
    connection: Mutex<Option<Connection>>,
    _file_lock: std::fs::File,
    recovered: bool,
}

const HOUR_SECS: i64 = 3_600;
const SPENT_HOURS: i64 = 24 * 7 * 9;
const LABEL_CHARS: usize = 40;
const MAX_TAGS: usize = 10;

fn label(text: &str) -> Option<String> {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let label: String = words
        .trim_start_matches('#')
        .chars()
        .take(LABEL_CHARS)
        .collect();
    let label = label.trim().to_owned();
    (!label.is_empty()).then_some(label)
}

fn version() -> u32 {
    1
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)
                .map_err(|error| StoreError::Open(error.to_string()))?;
        }
        let file_lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(beside(path, ".lock"))
            .map_err(|error| StoreError::Open(error.to_string()))?;
        file_lock.try_lock().map_err(|_| StoreError::InUse)?;
        let (mut data, mut connection, recovered) = match database::inspect(path)? {
            Found::Database(connection, data) => (data, Some(connection), false),
            Found::Legacy(data) => (data, None, false),
            Found::Missing => match database::inspect(&beside(path, ".bak"))? {
                Found::Missing => (Data::default(), None, false),
                Found::Legacy(data) | Found::Database(_, data) => (data, None, true),
                Found::Damaged(message) => return Err(unreadable_backup(&message)),
            },
            Found::Damaged(_) => match database::inspect(&beside(path, ".bak"))? {
                Found::Missing => {
                    return Err(StoreError::Open(format!(
                        "{} is damaged and no readable backup is available. The original file was left untouched.",
                        path.display()
                    )));
                }
                Found::Legacy(data) | Found::Database(_, data) => {
                    set_aside(path)?;
                    (data, None, true)
                }
                Found::Damaged(message) => return Err(unreadable_backup(&message)),
            },
        };
        let writable = data.ensure_writable().is_ok();
        let mut converted = false;
        if writable {
            if connection.is_none() {
                connection = Some(database::create(path, &mut data)?);
                converted = true;
            }
            if let Some(connection) = &connection {
                database::prepare(connection)?;
            }
        }
        let store = Self {
            path: path.to_path_buf(),
            data: Mutex::new(data),
            connection: Mutex::new(connection.filter(|_| writable)),
            _file_lock: file_lock,
            recovered,
        };
        if writable {
            let cleaned = store.clean()?;
            if converted || cleaned || database::backup_is_old(path) {
                store.refresh_backup()?;
            }
            drop_old_copy(path);
        }
        Ok(store)
    }

    fn clean(&self) -> Result<bool, StoreError> {
        let mut data = self.lock();
        let previous = data.clone();
        data.sessions.retain(|entry| {
            entry
                .deleted_at
                .is_none_or(|deleted| now().saturating_sub(deleted) < 30 * 24 * 60 * 60)
        });
        let mut changed = previous.sessions.len() != data.sessions.len();
        for entry in &mut data.sessions {
            let pictures = entry
                .messages
                .iter()
                .any(|message| message.blocks.as_deref().is_some_and(has_tool_images));
            if pictures {
                changed |= trim_stored_images(&mut Arc::make_mut(entry).messages);
            }
        }
        if changed {
            self.commit(&mut data, previous)?;
        }
        Ok(changed)
    }

    fn refresh_backup(&self) -> Result<(), StoreError> {
        let connection = self
            .connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        connection.as_ref().map_or(Ok(()), |connection| {
            database::refresh_backup(connection, &self.path)
        })
    }

    pub fn recovered(&self) -> bool {
        self.recovered
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn commit(&self, data: &mut Data, previous: Data) -> Result<(), StoreError> {
        let mut connection = self
            .connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(connection) = connection.as_mut() else {
            let version = previous.version;
            *data = previous;
            return Err(StoreError::TooNew(version));
        };
        if let Err(error) = database::write(connection, data, &previous) {
            *data = previous;
            return Err(error);
        }
        data.unsaved.clear();
        data.spent_changed = false;
        Ok(())
    }

    pub fn add_usage(
        &self,
        session: &str,
        usage: bh_types::Usage,
        cost: Option<u64>,
    ) -> Option<SessionTotals> {
        let mut data = self.lock();
        data.spend(cost.unwrap_or_default());
        let entry = data
            .session_mut(session)
            .filter(|entry| entry.deleted_at.is_none())?;
        let partial = entry
            .messages
            .iter()
            .any(|message| message.role == "assistant");
        let totals = entry.totals.get_or_insert_with(|| SessionTotals {
            partial,
            ..SessionTotals::default()
        });
        totals.add(usage);
        if let Some(cost) = cost {
            totals.cost_micros = totals.cost_micros.saturating_add(cost);
            totals.priced += 1;
            totals.covered += u64::from(usage.cost_micros == Some(0));
            totals.reported += u64::from(usage.cost_micros.is_some());
        }
        let totals = *totals;
        data.unsaved.insert(session.to_owned());
        Some(totals)
    }

    pub fn add_spend(&self, cost: u64) {
        self.lock().spend(cost);
    }

    pub fn spent_last_day(&self) -> u64 {
        let oldest = now().div_euclid(HOUR_SECS) - 23;
        self.lock()
            .spent
            .range(oldest..)
            .fold(0, |sum, (_, cost)| sum.saturating_add(*cost))
    }

    pub fn session_cost(&self, session: &str) -> u64 {
        self.lock()
            .sessions
            .iter()
            .find(|entry| entry.id == session)
            .and_then(|entry| entry.totals)
            .map_or(0, |totals| totals.cost_micros)
    }

    pub fn save_usage(&self) -> Result<(), StoreError> {
        let mut data = self.lock();
        if data.unsaved.is_empty() && !data.spent_changed {
            return Ok(());
        }
        data.ensure_writable()?;
        let previous = data.clone();
        self.commit(&mut data, previous)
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
        let mut data = self.lock();
        data.ensure_writable()?;
        if data.sessions.iter().any(|entry| entry.id == id) {
            return Ok(());
        }
        self.insert_session(&mut data, id, title, project)
    }

    pub fn open_empty_session(&self, project: Option<&str>) -> Result<String, StoreError> {
        let mut data = self.lock();
        if let Some(entry) = data
            .sessions
            .iter()
            .filter(|entry| {
                entry.deleted_at.is_none()
                    && entry.project.as_deref() == project
                    && entry.messages.is_empty()
                    && !entry.archived
            })
            .max_by_key(|entry| (entry.updated_at, entry.change))
        {
            return Ok(entry.id.clone());
        }
        data.ensure_writable()?;
        let mut id = self.new_session_id();
        while data.sessions.iter().any(|entry| entry.id == id) {
            id = self.new_session_id();
        }
        self.insert_session(&mut data, &id, "New session", project)?;
        Ok(id)
    }

    fn insert_session(
        &self,
        data: &mut Data,
        id: &str,
        title: &str,
        project: Option<&str>,
    ) -> Result<(), StoreError> {
        let now = now();
        let previous = data.clone();
        let change = data.next_change();
        data.sessions.push(Arc::new(Session {
            id: id.to_owned(),
            title: title.to_owned(),
            title_source: TitleSource::Auto,
            created_at: now,
            updated_at: now,
            change,
            project: project.map(str::to_owned),
            detached: false,
            pinned: false,
            archived: false,
            folder: None,
            tags: Vec::new(),
            deleted_at: None,
            messages: Vec::new(),
            usage: None,
            throughput: None,
            goal: None,
            pending_question: None,
            inbox: Vec::new(),
            known_files: Vec::new(),
            totals: None,
        }));
        self.commit(data, previous)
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
        data.ensure_writable()?;
        let previous = data.clone();
        let index = entry_index(&mut data, session, title, now);
        let change = data.next_change();
        let entry = Arc::make_mut(&mut data.sessions[index]);
        entry.change = change;
        if (entry.messages.is_empty() || entry.title.is_empty())
            && entry.title_source == TitleSource::Auto
        {
            title.clone_into(&mut entry.title);
        }
        entry.updated_at = now;
        let added_images = blocks.as_deref().is_some_and(has_tool_images);
        entry.messages.push(Arc::new(StoredMessage {
            role: role.to_owned(),
            text: text.to_owned(),
            blocks,
            at: Some(now),
        }));
        if role == "user" {
            entry.archived = false;
        }
        if added_images {
            trim_stored_images(&mut entry.messages);
        }
        self.commit(&mut data, previous)
    }

    pub fn extend_last_message(
        &self,
        session: &str,
        role: &str,
        blocks: Vec<ContentBlock>,
    ) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let previous = data.clone();
        let change = data.next_change();
        let Some(entry) = data.session_mut(session) else {
            return Err(StoreError::Query(format!(
                "the session store has no session {session}"
            )));
        };
        let Some(last) = entry
            .messages
            .last_mut()
            .map(Arc::make_mut)
            .filter(|message| message.role == role)
        else {
            return Err(StoreError::Query(format!(
                "the last message of session {session} is not a {role} message"
            )));
        };
        let added_images = has_tool_images(&blocks);
        last.blocks.get_or_insert_with(Vec::new).extend(blocks);
        if added_images {
            trim_stored_images(&mut entry.messages);
        }
        entry.change = change;
        entry.updated_at = now();
        self.commit(&mut data, previous)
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
        data.ensure_writable()?;
        let previous = data.clone();
        let change = data.next_change();
        let Some(entry) = data.session_mut(session) else {
            return Err(StoreError::Query(format!(
                "the session store has no session {session}"
            )));
        };
        entry.change = change;
        entry.project = project.map(str::to_owned);
        entry.detached = project.is_none();
        entry.updated_at = now();
        self.commit(&mut data, previous)
    }

    pub fn push_inbox(&self, session: &str, message: AgentMessage) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let previous = data.clone();
        let Some(entry) = data
            .session_mut(session)
            .filter(|entry| entry.deleted_at.is_none())
        else {
            return Ok(());
        };
        if entry.inbox.len() >= MAX_INBOX_MESSAGES {
            entry.inbox.remove(0);
        }
        entry.inbox.push(message);
        self.commit(&mut data, previous)
    }

    pub fn take_inbox(&self, session: &str) -> Result<Vec<AgentMessage>, StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let Some(index) = data.sessions.iter().position(|entry| {
            entry.id == session && entry.deleted_at.is_none() && !entry.inbox.is_empty()
        }) else {
            return Ok(Vec::new());
        };
        let previous = data.clone();
        let entry = Arc::make_mut(&mut data.sessions[index]);
        let taken = std::mem::take(&mut entry.inbox);
        self.commit(&mut data, previous)?;
        Ok(taken)
    }

    pub fn clear_inbox(&self, session: &str) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let Some(index) = data.sessions.iter().position(|entry| {
            entry.id == session && entry.deleted_at.is_none() && !entry.inbox.is_empty()
        }) else {
            return Ok(());
        };
        let previous = data.clone();
        let entry = Arc::make_mut(&mut data.sessions[index]);
        entry.inbox.clear();
        self.commit(&mut data, previous)
    }

    pub fn known_files(&self, session: &str) -> Vec<bh_types::KnownFile> {
        self.lock()
            .sessions
            .iter()
            .find(|entry| entry.id == session && entry.deleted_at.is_none())
            .map_or_default(|entry| entry.known_files.clone())
    }

    pub fn set_known_files(
        &self,
        session: &str,
        files: Vec<bh_types::KnownFile>,
    ) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let Some(index) = data.sessions.iter().position(|entry| entry.id == session) else {
            return Ok(());
        };
        if data.sessions[index].known_files == files {
            return Ok(());
        }
        let previous = data.clone();
        Arc::make_mut(&mut data.sessions[index]).known_files = files;
        self.commit(&mut data, previous)
    }

    pub fn goal(&self, session: &str) -> Option<String> {
        self.lock()
            .sessions
            .iter()
            .find(|entry| entry.id == session && entry.deleted_at.is_none())
            .and_then(|entry| entry.goal.clone())
    }

    pub fn set_goal(&self, session: &str, goal: Option<String>) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let Some(index) = data.sessions.iter().position(|entry| entry.id == session) else {
            return Err(StoreError::Query(format!(
                "the session store has no session {session}"
            )));
        };
        if data.sessions[index].goal == goal {
            return Ok(());
        }
        let previous = data.clone();
        let change = data.next_change();
        let entry = Arc::make_mut(&mut data.sessions[index]);
        entry.change = change;
        entry.goal = goal;
        self.commit(&mut data, previous)
    }

    pub fn set_pending_question(
        &self,
        session: &str,
        question: Option<PendingQuestion>,
    ) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let Some(index) = data.sessions.iter().position(|entry| entry.id == session) else {
            return Err(StoreError::Query(format!(
                "the session store has no session {session}"
            )));
        };
        if data.sessions[index].pending_question == question {
            return Ok(());
        }
        let previous = data.clone();
        let change = data.next_change();
        let entry = Arc::make_mut(&mut data.sessions[index]);
        entry.change = change;
        entry.pending_question = question;
        self.commit(&mut data, previous)
    }

    pub fn set_meter(
        &self,
        session: &str,
        usage: Option<RequestUsage>,
        throughput: Option<StoredThroughput>,
    ) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let previous = data.clone();
        let Some(entry) = data.session_mut(session) else {
            return Ok(());
        };
        entry.usage = usage.map(|usage| RequestUsage {
            totals: None,
            ..usage
        });
        entry.throughput = throughput;
        self.commit(&mut data, previous)
    }

    pub fn adopt_project(&self, session: &str, project: &str) -> Result<bool, StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let Some(entry) = data.session_mut(session) else {
            return Ok(false);
        };
        if entry.project.is_some() || entry.detached || !entry.messages.is_empty() {
            return Ok(false);
        }
        let previous = data.clone();
        let entry = data
            .session_mut(session)
            .expect("session was checked above");
        entry.project = Some(project.to_owned());
        self.commit(&mut data, previous)?;
        Ok(true)
    }

    pub fn rename_session(&self, session: &str, title: &str) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let previous = data.clone();
        let change = data.next_change();
        let Some(entry) = data.session_mut(session) else {
            return Err(StoreError::Query(format!(
                "the session store has no session {session}"
            )));
        };
        entry.change = change;
        title.clone_into(&mut entry.title);
        entry.title_source = TitleSource::User;
        entry.updated_at = now();
        self.commit(&mut data, previous)
    }

    pub fn set_flag(&self, session: &str, flag: SessionFlag, on: bool) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let previous = data.clone();
        let change = data.next_change();
        let Some(entry) = data
            .session_mut(session)
            .filter(|entry| entry.deleted_at.is_none())
        else {
            return Err(StoreError::Query(format!(
                "the session store has no session {session}"
            )));
        };
        match flag {
            SessionFlag::Pinned => entry.pinned = on,
            SessionFlag::Archived => entry.archived = on,
        }
        entry.change = change;
        self.commit(&mut data, previous)
    }

    pub fn set_labels(
        &self,
        session: &str,
        folder: Option<&str>,
        tags: &[String],
    ) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let previous = data.clone();
        let change = data.next_change();
        let Some(entry) = data
            .session_mut(session)
            .filter(|entry| entry.deleted_at.is_none())
        else {
            return Err(StoreError::Query(format!(
                "the session store has no session {session}"
            )));
        };
        entry.folder = folder.and_then(label);
        entry.tags.clear();
        for tag in tags.iter().filter_map(|tag| label(tag)) {
            let known = entry
                .tags
                .iter()
                .any(|kept| kept.to_lowercase() == tag.to_lowercase());
            if !known && entry.tags.len() < MAX_TAGS {
                entry.tags.push(tag);
            }
        }
        entry.change = change;
        self.commit(&mut data, previous)
    }

    pub fn import_session(
        &self,
        title: &str,
        messages: Vec<StoredMessage>,
    ) -> Result<String, StoreError> {
        let id = self.new_session_id();
        let now = now();
        let mut data = self.lock();
        data.ensure_writable()?;
        let previous = data.clone();
        let index = entry_index(&mut data, &id, title, now);
        let change = data.next_change();
        let entry = Arc::make_mut(&mut data.sessions[index]);
        entry.title_source = TitleSource::User;
        entry.detached = true;
        entry.change = change;
        entry.messages = messages.into_iter().map(Arc::new).collect();
        trim_stored_images(&mut entry.messages);
        self.commit(&mut data, previous)?;
        Ok(id)
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<report::SearchHit> {
        report::search(&self.lock().sessions, query, limit)
    }

    pub fn tool_usage(&self, since: Option<i64>) -> Vec<report::ToolUse> {
        report::tool_usage(&self.lock().sessions, since)
    }

    pub fn activity(&self, session: Option<&str>, offset_minutes: i64) -> report::Activity {
        let last_day = self.spent_last_day();
        let data = self.lock();
        report::Activity {
            last_day_micros: last_day,
            weeks: report::weeks(&data.spent, now(), offset_minutes),
            ..report::activity(&data.sessions, session, now(), offset_minutes)
        }
    }

    pub fn truncate_messages(&self, session: &str, keep: usize) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let previous = data.clone();
        let change = data.next_change();
        let Some(entry) = data
            .session_mut(session)
            .filter(|entry| entry.deleted_at.is_none())
        else {
            return Err(StoreError::Query(format!(
                "the session store has no session {session}"
            )));
        };
        if keep < entry.messages.len() {
            entry.usage = None;
            entry.throughput = None;
        }
        entry.messages.truncate(keep);
        entry.pending_question = None;
        entry.change = change;
        entry.updated_at = now();
        self.commit(&mut data, previous)
    }

    pub fn fork_session(
        &self,
        source: &str,
        id: &str,
        title: &str,
        keep: Option<usize>,
    ) -> Result<(), StoreError> {
        let now = now();
        let mut data = self.lock();
        data.ensure_writable()?;
        let Some(origin) = data
            .sessions
            .iter()
            .find(|entry| entry.id == source && entry.deleted_at.is_none())
        else {
            return Err(StoreError::Query(format!(
                "the session store has no session {source}"
            )));
        };
        let take = keep.unwrap_or(origin.messages.len());
        let messages: Vec<Arc<StoredMessage>> =
            origin.messages.iter().take(take).cloned().collect();
        let project = origin.project.clone();
        let detached = origin.detached;
        let previous = data.clone();
        let change = data.next_change();
        data.sessions.push(Arc::new(Session {
            id: id.to_owned(),
            title: title.to_owned(),
            title_source: TitleSource::User,
            created_at: now,
            updated_at: now,
            change,
            project,
            detached,
            pinned: false,
            archived: false,
            folder: None,
            tags: Vec::new(),
            deleted_at: None,
            messages,
            usage: None,
            throughput: None,
            goal: None,
            pending_question: None,
            inbox: Vec::new(),
            known_files: Vec::new(),
            totals: None,
        }));
        self.commit(&mut data, previous)
    }

    pub fn auto_title(&self, session: &str, title: &str) -> Result<bool, StoreError> {
        let title = title.trim();
        if title.is_empty() {
            return Ok(false);
        }
        let mut data = self.lock();
        data.ensure_writable()?;
        let Some(index) = data
            .sessions
            .iter()
            .position(|entry| entry.id == session && entry.deleted_at.is_none())
        else {
            return Ok(false);
        };
        if data.sessions[index].title_source != TitleSource::Auto {
            return Ok(false);
        }
        if data.sessions[index].title == title {
            return Ok(false);
        }
        let previous = data.clone();
        let change = data.next_change();
        let entry = Arc::make_mut(&mut data.sessions[index]);
        entry.change = change;
        title.clone_into(&mut entry.title);
        entry.updated_at = now();
        self.commit(&mut data, previous)?;
        Ok(true)
    }

    pub fn title_source(&self, session: &str) -> Result<Option<TitleSource>, StoreError> {
        let data = self.lock();
        Ok(data
            .sessions
            .iter()
            .find(|entry| entry.id == session)
            .map(|entry| entry.title_source))
    }

    pub fn session_metadata(&self, session: &str) -> Option<(Option<String>, Vec<AgentMessage>)> {
        self.lock()
            .sessions
            .iter()
            .find(|entry| entry.id == session && entry.deleted_at.is_none())
            .map(|entry| (entry.project.clone(), entry.inbox.clone()))
    }

    pub fn message_page(
        &self,
        session: &str,
        index: usize,
        offset: usize,
    ) -> Option<(String, String, bool)> {
        let data = self.lock();
        let entry = data
            .sessions
            .iter()
            .find(|entry| entry.id == session && entry.deleted_at.is_none())?;
        let message = entry.messages.get(index)?;
        if !matches!(message.role.as_str(), "user" | "assistant") || message.text.is_empty() {
            return None;
        }
        let mut chars = message.text.chars().skip(offset);
        let page = chars.by_ref().take(8000).collect();
        Some((message.role.clone(), page, chars.next().is_some()))
    }

    pub fn view(&self, session: &str) -> Result<Option<SessionView>, StoreError> {
        let data = self.lock();
        Ok(data
            .sessions
            .iter()
            .find(|entry| entry.id == session && entry.deleted_at.is_none())
            .map(|entry| SessionView {
                id: entry.id.clone(),
                title: entry.title.clone(),
                project: entry.project.clone(),
                messages: owned(&entry.messages),
                usage: usage_with_totals(entry),
                throughput: entry.throughput,
                pending_question: entry.pending_question.clone(),
                inbox: entry.inbox.clone(),
            }))
    }

    pub fn list(&self, limit: usize) -> Result<Vec<SessionSummary>, StoreError> {
        let data = self.lock();
        let mut entries: Vec<&Arc<Session>> = data
            .sessions
            .iter()
            .rev()
            .filter(|entry| entry.deleted_at.is_none())
            .collect();
        entries.sort_by_key(|entry| std::cmp::Reverse((entry.updated_at, entry.change)));
        Ok(entries
            .into_iter()
            .take(limit)
            .map(|entry| summarize(entry))
            .collect())
    }

    pub fn list_deleted(&self, limit: usize) -> Result<Vec<SessionSummary>, StoreError> {
        let data = self.lock();
        let mut entries: Vec<&Arc<Session>> = data
            .sessions
            .iter()
            .filter(|entry| entry.deleted_at.is_some())
            .collect();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.deleted_at));
        Ok(entries
            .into_iter()
            .take(limit)
            .map(|entry| summarize(entry))
            .collect())
    }

    pub fn message_count(&self, session: &str) -> usize {
        self.lock()
            .sessions
            .iter()
            .find(|entry| entry.id == session)
            .map_or(0, |entry| entry.messages.len())
    }

    pub fn has_user_message(&self, session: &str) -> bool {
        self.lock()
            .sessions
            .iter()
            .find(|entry| entry.id == session)
            .is_some_and(|entry| entry.messages.iter().any(|message| message.role == "user"))
    }

    pub fn project_history(
        &self,
        current: &str,
        session: Option<&str>,
        query: Option<&str>,
        offset: usize,
    ) -> Vec<(String, String, usize, String, String)> {
        let data = self.lock();
        let Some(project) = data
            .sessions
            .iter()
            .find(|entry| entry.id == current && entry.deleted_at.is_none() && !entry.detached)
            .and_then(|entry| entry.project.as_deref())
            .filter(|p| !p.trim().is_empty())
        else {
            return Vec::new();
        };
        let mut entries: Vec<_> = data
            .sessions
            .iter()
            .filter(|entry| {
                entry.deleted_at.is_none()
                    && !entry.detached
                    && entry.project.as_deref() == Some(project)
                    && session.is_none_or(|id| entry.id == id)
            })
            .collect();
        entries.sort_by_key(|entry| std::cmp::Reverse((entry.updated_at, entry.change)));
        let mut hits = Vec::new();
        let needle = query.map(str::to_lowercase);
        for entry in entries.into_iter().take(100) {
            let messages = entry.messages.iter().enumerate().skip(offset);
            let ordered: Box<dyn Iterator<Item = _> + '_> = if needle.is_some() {
                Box::new(messages.rev().take(500))
            } else {
                Box::new(messages)
            };
            for (index, message) in ordered {
                if !matches!(message.role.as_str(), "user" | "assistant") || message.text.is_empty()
                {
                    continue;
                }
                let start = if let Some(needle) = &needle {
                    let lower = message.text.to_lowercase();
                    let Some(pos) = lower.find(needle) else {
                        continue;
                    };
                    lower[..pos].chars().count().saturating_sub(120)
                } else {
                    0
                };
                hits.push((
                    entry.id.clone(),
                    entry.title.clone(),
                    index,
                    message.role.clone(),
                    message
                        .text
                        .chars()
                        .skip(start)
                        .take(if needle.is_some() { 600 } else { 1800 })
                        .collect(),
                ));
                if hits.len() >= if needle.is_some() { 20 } else { 10 } {
                    return hits;
                }
            }
        }
        hits
    }

    pub fn messages(&self, session: &str) -> Result<Vec<StoredMessage>, StoreError> {
        let data = self.lock();
        Ok(data
            .sessions
            .iter()
            .find(|entry| entry.id == session)
            .map_or_else(Vec::new, |entry| owned(&entry.messages)))
    }

    pub fn delete(&self, session: &str) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let previous = data.clone();
        if let Some(entry) = data.session_mut(session) {
            entry.deleted_at = Some(now());
        }
        self.commit(&mut data, previous)
    }

    pub fn trash_entry(&self, id: &str) -> Option<(String, i64)> {
        self.lock()
            .sessions
            .iter()
            .find(|entry| entry.id == id)
            .and_then(|entry| entry.deleted_at.map(|stamp| (entry.title.clone(), stamp)))
    }
    pub fn purge(&self, session: &str, deleted_at: i64) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let index = data
            .sessions
            .iter()
            .position(|entry| entry.id == session && entry.deleted_at == Some(deleted_at))
            .ok_or_else(|| {
                StoreError::Query(
                    "This conversation is no longer in the trash. Refresh and try again.".into(),
                )
            })?;
        let previous = data.clone();
        data.sessions.remove(index);
        self.commit(&mut data, previous)?;
        drop(data);
        let copy = database::legacy_copy(&self.path);
        let cleared = if copy.exists() {
            std::fs::remove_file(&copy).map_err(|error| StoreError::Query(error.to_string()))
        } else {
            Ok(())
        };
        cleared
            .and_then(|()| self.refresh_backup())
            .map_err(|error| {
                StoreError::Query(format!(
                    "The conversation was deleted, but its backup copies could not be cleaned: {error}"
                ))
            })
    }

    pub fn restore(&self, session: &str) -> Result<(), StoreError> {
        let mut data = self.lock();
        data.ensure_writable()?;
        let previous = data.clone();
        let entry = data
            .session_mut(session)
            .filter(|entry| entry.deleted_at.is_some())
            .ok_or_else(|| StoreError::Query("deleted session not found".to_owned()))?;
        entry.deleted_at = None;
        self.commit(&mut data, previous)
    }
}

fn set_aside(path: &Path) -> Result<(), StoreError> {
    let kept = path.with_extension(format!("unreadable-{}.db", now()));
    std::fs::rename(path, &kept).map_err(|error| StoreError::Open(error.to_string()))?;
    for suffix in ["-wal", "-shm"] {
        let extra = beside(path, suffix);
        if extra.exists() {
            std::fs::rename(&extra, beside(&kept, suffix))
                .map_err(|error| StoreError::Open(error.to_string()))?;
        }
    }
    tracing::warn!(
        kept = %kept.display(),
        "the session file could not be read and was set aside"
    );
    Ok(())
}

fn unreadable_backup(message: &str) -> StoreError {
    StoreError::Open(format!("session backup is unreadable: {message}"))
}

fn drop_old_copy(path: &Path) {
    let copy = database::legacy_copy(path);
    let old = std::fs::metadata(&copy)
        .and_then(|metadata| metadata.created())
        .is_ok_and(|created| {
            created
                .elapsed()
                .is_ok_and(|age| age > std::time::Duration::from_hours(30 * 24))
        });
    if old && let Err(error) = std::fs::remove_file(&copy) {
        tracing::warn!(%error, "the copy of the old session file could not be removed");
    }
}

fn owned(messages: &[Arc<StoredMessage>]) -> Vec<StoredMessage> {
    messages.iter().map(|message| (**message).clone()).collect()
}

fn usage_with_totals(entry: &Session) -> Option<RequestUsage> {
    if entry.totals.is_none() {
        return entry.usage.clone();
    }
    Some(RequestUsage {
        totals: entry.totals,
        ..entry.usage.clone().unwrap_or_default()
    })
}

fn summarize(entry: &Session) -> SessionSummary {
    let mut user_messages = 0;
    let mut assistant_messages = 0;
    for message in &entry.messages {
        match message.role.as_str() {
            "assistant" => assistant_messages += 1,
            "user" if !is_tool_result(message) => user_messages += 1,
            _ => {}
        }
    }
    SessionSummary {
        id: entry.id.clone(),
        title: entry.title.clone(),
        updated_at: entry.updated_at,
        created_at: entry.created_at,
        message_count: entry.messages.len(),
        user_messages,
        assistant_messages,
        project: entry.project.clone(),
        pinned: entry.pinned,
        archived: entry.archived,
        folder: entry.folder.clone(),
        tags: entry.tags.clone(),
    }
}

fn is_tool_result(message: &StoredMessage) -> bool {
    message.blocks.as_ref().is_some_and(|blocks| {
        !blocks.is_empty()
            && blocks
                .iter()
                .all(|block| matches!(block, ContentBlock::ToolResult(_)))
    })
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
    data.sessions.push(Arc::new(Session {
        id: session.to_owned(),
        title: title.to_owned(),
        title_source: TitleSource::Auto,
        created_at: now,
        updated_at: now,
        change: 0,
        project: None,
        detached: false,
        pinned: false,
        archived: false,
        folder: None,
        tags: Vec::new(),
        deleted_at: None,
        messages: Vec::new(),
        usage: None,
        throughput: None,
        goal: None,
        pending_question: None,
        inbox: Vec::new(),
        known_files: Vec::new(),
        totals: None,
    }));
    data.sessions.len() - 1
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicU64, Ordering},
        },
    };

    use bh_types::{ContentBlock, TextBlock};

    use super::{Store, StoreError};

    pub(crate) fn scratch() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let name = format!(
            "bh-store-test-{}-{}-{stamp}.json",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        std::env::temp_dir().join(name)
    }

    #[test]
    fn the_tokens_of_every_request_are_added_up_and_kept() {
        let path = scratch();
        let usage = bh_types::Usage {
            input_tokens: 10,
            output_tokens: 5,
            cache_read_tokens: 90,
            ..bh_types::Usage::default()
        };
        {
            let store = Store::open(&path).unwrap();
            store.create_session("one", "One", None).unwrap();
            store.save_usage().unwrap();
            assert_eq!(store.add_usage("missing", usage, None), None);
            store.add_usage("one", usage, None).unwrap();
            store
                .append_message("one", "One", "assistant", "hi", None)
                .unwrap();
            let totals = store.add_usage("one", usage, None).unwrap();
            assert_eq!((totals.requests, totals.partial), (2, false));
            store
                .set_meter(
                    "one",
                    Some(bh_types::ipc::RequestUsage {
                        usage: Some(usage),
                        ..bh_types::ipc::RequestUsage::default()
                    }),
                    None,
                )
                .unwrap();
            store.add_usage("one", usage, None).unwrap();
            store.save_usage().unwrap();
        }
        let store = Store::open(&path).unwrap();
        let view = store.view("one").unwrap().unwrap().usage.unwrap();
        assert_eq!(view.usage, Some(usage));
        let totals = view.totals.unwrap();
        assert_eq!(totals.requests, 3);
        assert_eq!(totals.usage.input_tokens, 30);
        assert_eq!(totals.usage.output_tokens, 15);
        assert_eq!(totals.usage.cache_read_tokens, 270);
        store.fork_session("one", "two", "Two", None).unwrap();
        assert!(store.add_usage("two", usage, None).unwrap().partial);
    }

    #[test]
    fn the_files_a_conversation_read_are_kept_across_restarts() {
        let path = scratch();
        let files = vec![bh_types::KnownFile {
            path: "C:/project/a.txt".to_owned(),
            digest: "ab".repeat(32),
            bytes: 3,
            written: false,
        }];
        {
            let store = Store::open(&path).unwrap();
            store.create_session("one", "One", None).unwrap();
            store.set_known_files("one", files.clone()).unwrap();
            store.set_known_files("missing", files.clone()).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.known_files("one"), files);
        assert_eq!(store.known_files("missing"), []);
        store.set_known_files("one", Vec::new()).unwrap();
        assert_eq!(store.known_files("one"), []);
    }

    fn text_block(text: &str) -> ContentBlock {
        ContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })
    }

    #[test]
    fn opening_history_removes_old_tool_images_from_both_files_but_keeps_attachments() {
        use bh_types::{ImageBlock, ToolCallId, ToolResultBlock, ToolResultPart};
        let path = scratch();
        let image = |data: &str| ImageBlock {
            media_type: "image/png".into(),
            data: data.into(),
        };
        let mut blocks = vec![ContentBlock::Image(image("original"))];
        blocks.push(ContentBlock::ToolResult(ToolResultBlock {
            call_id: ToolCallId::new("call-1"),
            content: ["obsolete", "second", "third", "latest"]
                .map(|value| ToolResultPart::Image(image(value)))
                .to_vec(),
            is_error: false,
        }));
        let store = Store::open(&path).unwrap();
        store
            .append_message("s", "Title", "user", "", None)
            .unwrap();
        {
            let mut data = store.lock();
            let previous = data.clone();
            let entry = Arc::make_mut(&mut data.sessions[0]);
            Arc::make_mut(&mut entry.messages[0]).blocks = Some(blocks);
            store.commit(&mut data, previous).unwrap();
        }
        drop(store);
        let store = Store::open(&path).unwrap();
        for file in [path.clone(), beside(&path, ".bak")] {
            let text = saved(&file);
            assert!(!text.contains("obsolete"));
            for value in ["original", "second", "third", "latest", "call-1"] {
                assert!(text.contains(value));
            }
        }
        drop(store);
        discard(&path);
    }

    #[test]
    fn appended_and_extended_results_evict_old_images_before_reopening() {
        use bh_types::{ImageBlock, ToolCallId, ToolResultBlock, ToolResultPart};
        let path = scratch();
        let store = Store::open(&path).unwrap();
        let result = |id: &str| {
            vec![ContentBlock::ToolResult(ToolResultBlock {
                call_id: ToolCallId::new(id),
                content: vec![ToolResultPart::Image(ImageBlock {
                    media_type: "image/png".into(),
                    data: format!("image-{id}"),
                })],
                is_error: false,
            })]
        };
        for id in ["one", "two", "three", "four"] {
            store
                .append_message("s", "Title", "user", "", Some(result(id)))
                .unwrap();
        }
        let text = saved(&path);
        assert!(!text.contains("image-one"));
        assert!(text.contains("image-two"));
        store
            .extend_last_message("s", "user", result("five"))
            .unwrap();
        let text = saved(&path);
        assert!(!text.contains("image-two"));
        assert!(text.contains("image-three"));
        assert!(text.contains("image-five"));
        drop(store);
        discard(&path);
    }

    #[test]
    fn tool_image_budget_spans_messages_and_preserves_result_text() {
        use bh_types::{ImageBlock, ToolCallId, ToolResultBlock, ToolResultPart};
        let result = |size| {
            vec![ContentBlock::ToolResult(ToolResultBlock {
                call_id: ToolCallId::new("call-1"),
                content: vec![
                    ToolResultPart::Text {
                        text: "output".into(),
                    },
                    ToolResultPart::Image(ImageBlock {
                        media_type: "image/png".into(),
                        data: "a".repeat(size),
                    }),
                ],
                is_error: false,
            })]
        };
        let mut messages = [result(1), result(3 * 1024 * 1024), result(3 * 1024 * 1024)];
        assert!(super::trim_tool_images(messages.iter_mut()));
        assert!(!super::trim_tool_images(messages.iter_mut()));
        for (index, blocks) in messages.iter().enumerate() {
            let ContentBlock::ToolResult(result) = &blocks[0] else {
                panic!()
            };
            assert!(
                matches!(&result.content[0], ToolResultPart::Text { text } if text == "output")
            );
            assert_eq!(
                matches!(result.content[1], ToolResultPart::Image(_)),
                index > 0
            );
        }
    }

    #[test]
    fn truncating_keeps_only_the_first_messages() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "First", None).unwrap();
        for (role, text) in [("user", "a"), ("assistant", "b"), ("user", "c")] {
            store
                .append_message("s-1", "First", role, text, None)
                .unwrap();
        }
        let before = saved(&path);
        store.set_pending_question("s-1", None).unwrap();
        assert_eq!(before, saved(&path));
        assert!(store.has_user_message("s-1"));
        assert_eq!(store.message_count("s-1"), 3);
        store
            .set_meter(
                "s-1",
                None,
                Some(super::StoredThroughput {
                    tokens: 42,
                    elapsed_ms: 300,
                }),
            )
            .unwrap();
        store.truncate_messages("s-1", 2).unwrap();
        assert!(store.view("s-1").unwrap().unwrap().throughput.is_none());
        let kept: Vec<String> = store
            .messages("s-1")
            .unwrap()
            .into_iter()
            .map(|message| message.text)
            .collect();
        assert_eq!(kept, vec!["a", "b"]);
        assert!(store.truncate_messages("s-404", 0).is_err());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_forked_session_copies_the_messages_and_the_project_without_touching_the_source() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store
            .create_session("s-1", "First", Some("C:/work"))
            .unwrap();
        for (role, text) in [("user", "a"), ("assistant", "b"), ("user", "c")] {
            store
                .append_message("s-1", "First", role, text, None)
                .unwrap();
        }
        store
            .fork_session("s-1", "s-2", "First (branch)", Some(2))
            .unwrap();
        let fork = store.view("s-2").unwrap().unwrap();
        assert_eq!(fork.title, "First (branch)");
        assert_eq!(fork.messages.len(), 2);
        assert_eq!(fork.project.as_deref(), Some("C:/work"));
        assert_eq!(store.view("s-1").unwrap().unwrap().messages.len(), 3);
        store.fork_session("s-1", "s-3", "All", None).unwrap();
        assert_eq!(store.view("s-3").unwrap().unwrap().messages.len(), 3);
        assert!(store.fork_session("s-404", "s-4", "x", None).is_err());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn context_pages_preserve_character_boundaries_and_session_scope() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("a", "First", Some("project")).unwrap();
        store.create_session("b", "Second", None).unwrap();
        let text = format!("{}end", "a\u{0301}".repeat(4000));
        store
            .append_message("a", "First", "user", &text, None)
            .unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        let (_, first, more) = store.message_page("a", 0, 0).unwrap();
        assert!(more);
        let (_, second, more) = store.message_page("a", 0, 8000).unwrap();
        assert!(!more);
        assert_eq!(first + &second, text);
        assert!(store.message_page("b", 0, 0).is_none());
        assert_eq!(
            store.session_metadata("a").unwrap().0.as_deref(),
            Some("project")
        );
        store.delete("a").unwrap();
        assert!(store.session_metadata("a").is_none());
        assert!(store.message_page("a", 0, 0).is_none());
        drop(store);
        std::fs::remove_file(path).unwrap();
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
    fn an_automatic_title_is_replaced_but_a_chosen_one_is_kept() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "New session", None).unwrap();
        store
            .append_message("s-1", "Fix the parser", "user", "fix it", None)
            .unwrap();
        assert!(
            store
                .auto_title("s-1", "Parser crash on empty input")
                .unwrap()
        );
        assert_eq!(
            store.view("s-1").unwrap().unwrap().title,
            "Parser crash on empty input"
        );
        assert!(
            !store
                .auto_title("s-1", "Parser crash on empty input")
                .unwrap()
        );
        store.rename_session("s-1", "My own name").unwrap();
        assert!(!store.auto_title("s-1", "Something else").unwrap());
        assert_eq!(store.view("s-1").unwrap().unwrap().title, "My own name");
        assert!(!store.auto_title("s-404", "Nowhere").unwrap());
        discard(&path);
    }

    #[test]
    fn a_name_chosen_before_the_first_message_survives_it() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "New session", None).unwrap();
        store.rename_session("s-1", "Planned work").unwrap();
        store
            .append_message("s-1", "Fix the parser", "user", "fix it", None)
            .unwrap();
        assert_eq!(store.view("s-1").unwrap().unwrap().title, "Planned work");
        assert_eq!(
            store.title_source("s-1").unwrap(),
            Some(super::TitleSource::User)
        );
        discard(&path);
    }

    #[test]
    fn a_chosen_title_stays_chosen_after_reopening() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "New session", None).unwrap();
        store.rename_session("s-1", "Mine").unwrap();
        drop(store);
        let reopened = Store::open(&path).unwrap();
        assert_eq!(
            reopened.title_source("s-1").unwrap(),
            Some(super::TitleSource::User)
        );
        assert!(!reopened.auto_title("s-1", "Suggested").unwrap());
        discard(&path);
    }

    #[test]
    fn an_old_file_without_a_title_source_reads_as_automatic() {
        let path = scratch();
        let legacy = r#"{"sessions":[{"id":"s-old","title":"Old name","created_at":1,"updated_at":2,"messages":[{"role":"user","text":"legacy"}]}]}"#;
        std::fs::write(&path, legacy).unwrap();
        let store = Store::open(&path).unwrap();
        assert_eq!(
            store.title_source("s-old").unwrap(),
            Some(super::TitleSource::Auto)
        );
        assert!(store.auto_title("s-old", "New name").unwrap());
        assert_eq!(store.view("s-old").unwrap().unwrap().title, "New name");
        discard(&path);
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
    fn blocks_extend_the_last_message_of_the_same_role_in_one_row() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store
            .append_message("s-1", "First", "user", "hi", Some(vec![text_block("hi")]))
            .unwrap();
        store
            .append_message("s-1", "First", "user", "", Some(vec![text_block("a")]))
            .unwrap();
        store
            .extend_last_message("s-1", "user", vec![text_block("b"), text_block("c")])
            .unwrap();
        let messages = store.messages("s-1").unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].blocks.as_deref().unwrap().len(), 3);
        drop(store);
        let reopened = Store::open(&path).unwrap();
        assert_eq!(
            reopened.messages("s-1").unwrap()[1]
                .blocks
                .as_deref()
                .unwrap()
                .len(),
            3
        );
        drop(reopened);
        discard(&path);
    }

    #[test]
    fn extending_the_last_message_refuses_a_different_role_or_a_missing_session() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store
            .append_message(
                "s-1",
                "First",
                "assistant",
                "x",
                Some(vec![text_block("x")]),
            )
            .unwrap();
        assert!(
            store
                .extend_last_message("s-1", "user", vec![text_block("y")])
                .is_err()
        );
        assert!(
            store
                .extend_last_message("s-404", "user", vec![text_block("y")])
                .is_err()
        );
        assert_eq!(store.messages("s-1").unwrap().len(), 1);
        assert_eq!(
            store.messages("s-1").unwrap()[0]
                .blocks
                .as_deref()
                .unwrap()
                .len(),
            1
        );
        drop(store);
        discard(&path);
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
    fn concurrent_requests_reuse_one_empty_session_per_project() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| store.open_empty_session(Some("p")).unwrap()))
                .collect();
            let ids: Vec<_> = handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect();
            assert!(ids.iter().all(|id| *id == ids[0]));
            assert_ne!(store.open_empty_session(None).unwrap(), ids[0]);
        });
        assert_eq!(store.list(10).unwrap().len(), 2);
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
    fn an_unreadable_file_is_left_untouched_and_open_fails() {
        let path = scratch();
        std::fs::write(&path, "{ not json").unwrap();
        assert!(matches!(Store::open(&path), Err(StoreError::Open(_))));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
        assert_eq!(kept_beside(&path), Vec::<PathBuf>::new());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_session_file_that_is_not_utf8_is_left_byte_for_byte() {
        let path = scratch();
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "{\"sessions\":[]}".encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        std::fs::write(&path, &bytes).unwrap();
        assert!(matches!(Store::open(&path), Err(StoreError::Open(_))));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(kept_beside(&path), Vec::<PathBuf>::new());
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
        drop(store);
        let reopened = Store::open(&path).unwrap();
        assert_eq!(reopened.list(10).unwrap()[0].id, "s-new");
        drop(reopened);
        discard(&path);
    }

    #[test]
    fn a_summary_counts_messages_and_separates_user_prompts() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "Title", None).unwrap();
        store
            .append_message("s-1", "Title", "user", "hello", None)
            .unwrap();
        store
            .append_message("s-1", "Title", "assistant", "hi", None)
            .unwrap();
        let result = bh_types::ContentBlock::ToolResult(bh_types::ToolResultBlock {
            call_id: bh_types::ToolCallId::new("call-1"),
            content: vec![bh_types::ToolResultPart::Text {
                text: "output".to_owned(),
            }],
            is_error: false,
        });
        store
            .append_message("s-1", "Title", "user", "", Some(vec![result]))
            .unwrap();
        let summary = &store.list(10).unwrap()[0];
        assert_eq!(summary.message_count, 3);
        assert_eq!(summary.user_messages, 1);
        assert_eq!(summary.assistant_messages, 1);
        assert!(summary.created_at > 0);
        assert!(summary.updated_at >= summary.created_at);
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
        drop(store);
        let reopened = Store::open(&path).unwrap();
        let project = |id: &str| reopened.view(id).unwrap().unwrap().project;
        assert_eq!(project("s-free").as_deref(), Some("p-2"));
        assert_eq!(project("s-bound").as_deref(), Some("p-1"));
        assert_eq!(project("s-none"), None);
        assert!(!reopened.adopt_project("s-none", "p-2").unwrap());
        reopened.set_project("s-none", Some("p-3")).unwrap();
        assert_eq!(
            reopened.view("s-none").unwrap().unwrap().project.as_deref(),
            Some("p-3")
        );
        drop(reopened);
        discard(&path);
    }

    #[test]
    fn setting_the_project_of_an_unknown_session_fails() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        assert!(store.set_project("s-missing", Some("p")).is_err());
        std::fs::remove_file(path).ok();
    }

    fn saved(path: &std::path::Path) -> String {
        let connection = rusqlite::Connection::open(path).unwrap();
        let mut statement = connection
            .prepare("SELECT head FROM sessions UNION ALL SELECT body FROM messages")
            .unwrap();
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap();
        rows.map(Result::unwrap).collect()
    }

    fn beside(path: &std::path::Path, suffix: &str) -> PathBuf {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    }

    fn discard(path: &std::path::Path) {
        for kept in kept_beside(path) {
            std::fs::remove_file(kept).ok();
        }
        std::fs::remove_file(super::database::legacy_copy(path)).ok();
        for suffix in [".bak", ".lock", ".tmp", "-wal", "-shm"] {
            std::fs::remove_file(beside(path, suffix)).ok();
        }
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn a_second_open_of_the_same_file_is_refused_and_the_first_keeps_its_sessions() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store
            .append_message("s-1", "First", "user", "hi", None)
            .unwrap();
        let second = Store::open(&path);
        assert!(matches!(second, Err(StoreError::InUse)));
        store
            .append_message("s-1", "First", "assistant", "hello", None)
            .unwrap();
        drop(store);
        let reopened = Store::open(&path).unwrap();
        assert_eq!(reopened.view("s-1").unwrap().unwrap().messages.len(), 2);
        drop(reopened);
        discard(&path);
    }

    #[cfg(windows)]
    #[test]
    fn a_file_held_by_another_program_is_left_untouched() {
        use std::os::windows::fs::OpenOptionsExt;

        let path = scratch();
        let original = r#"{"sessions":[{"id":"s-1","title":"Kept","created_at":1,"updated_at":1,"messages":[]}]}"#;
        std::fs::write(&path, original).unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let opened = Store::open(&path);
        assert!(matches!(opened, Err(StoreError::Open(_))));
        drop(held);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert_eq!(kept_beside(&path), Vec::<PathBuf>::new());
        assert!(!beside(&path, ".bak").exists());
        assert!(!beside(&path, ".tmp").exists());
        discard(&path);
    }

    #[test]
    fn an_empty_file_loads_every_session_from_the_backup() {
        let path = scratch();
        let backup = r#"{"sessions":[{"id":"s-1","title":"One","created_at":1,"updated_at":1,"messages":[{"role":"user","text":"a"}]},{"id":"s-2","title":"Two","created_at":2,"updated_at":2,"messages":[]}]}"#;
        std::fs::write(&path, "").unwrap();
        std::fs::write(beside(&path, ".bak"), backup).unwrap();
        let store = Store::open(&path).unwrap();
        assert!(store.recovered());
        assert_eq!(store.list(10).unwrap().len(), 2);
        assert_eq!(store.view("s-1").unwrap().unwrap().messages.len(), 1);
        drop(store);
        discard(&path);
    }

    #[test]
    fn a_missing_file_loads_the_backup_left_by_an_interrupted_save() {
        let path = scratch();
        let backup = r#"{"sessions":[{"id":"s-1","title":"One","created_at":1,"updated_at":1,"messages":[]}]}"#;
        std::fs::write(beside(&path, ".bak"), backup).unwrap();
        let store = Store::open(&path).unwrap();
        assert!(store.recovered());
        assert_eq!(store.list(10).unwrap()[0].id, "s-1");
        drop(store);
        discard(&path);
    }

    #[test]
    fn a_damaged_database_falls_back_to_the_last_backup_and_is_kept() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store
            .append_message("s-1", "One", "user", "first", None)
            .unwrap();
        store.refresh_backup().unwrap();
        store.create_session("s-2", "Two", None).unwrap();
        drop(store);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[100..].fill(0xAB);
        std::fs::write(&path, bytes).unwrap();
        let store = Store::open(&path).unwrap();
        assert!(store.recovered());
        assert_eq!(store.list(10).unwrap().len(), 1);
        assert_eq!(store.messages("s-1").unwrap()[0].text, "first");
        assert_eq!(kept_beside(&path).len(), 1);
        drop(store);
        discard(&path);
    }

    #[test]
    fn an_old_json_file_becomes_a_database_and_a_copy_is_kept_until_a_purge() {
        let path = scratch();
        let legacy = r#"{"version":1,"changes":7,"sessions":[{"id":"s-1","title":"One","created_at":1,"updated_at":1,"messages":[{"role":"user","text":"a"},{"role":"assistant","text":"b"}]},{"id":"s-2","title":"Two","created_at":1,"updated_at":1,"messages":[{"role":"user","text":"c"}]}]}"#;
        std::fs::write(&path, legacy).unwrap();
        let store = Store::open(&path).unwrap();
        assert!(!store.recovered());
        let copy = super::database::legacy_copy(&path);
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), legacy);
        assert!(
            std::fs::read(&path)
                .unwrap()
                .starts_with(b"SQLite format 3")
        );
        store.delete("s-2").unwrap();
        let stamp = store.trash_entry("s-2").unwrap().1;
        store.purge("s-2", stamp).unwrap();
        assert!(!copy.exists());
        drop(store);
        let store = Store::open(&path).unwrap();
        let texts: Vec<String> = store
            .messages("s-1")
            .unwrap()
            .into_iter()
            .map(|message| message.text)
            .collect();
        assert_eq!(texts, ["a", "b"]);
        assert_eq!(store.lock().changes, 7);
        drop(store);
        discard(&path);
    }

    #[test]
    fn a_new_message_writes_only_its_own_row() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        for index in 0..50 {
            store
                .append_message("s-1", "One", "user", &format!("text {index}"), None)
                .unwrap();
        }
        let written = || {
            store
                .connection
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .total_changes()
        };
        let before = written();
        store
            .append_message("s-1", "One", "assistant", "last", None)
            .unwrap();
        assert_eq!(written() - before, 3);
        drop(store);
        assert_eq!(
            Store::open(&path).unwrap().messages("s-1").unwrap().len(),
            51
        );
        discard(&path);
    }

    #[test]
    fn spending_is_kept_per_conversation_and_for_the_last_day() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "One", None).unwrap();
        let usage = bh_types::Usage {
            input_tokens: 12,
            ..bh_types::Usage::default()
        };
        store.add_usage("s-1", usage, Some(700)).unwrap();
        store.add_usage("s-1", usage, None).unwrap();
        store.add_usage("gone", usage, Some(40));
        store.add_spend(5);
        store.save_usage().unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.session_cost("s-1"), 700);
        assert_eq!(store.spent_last_day(), 745);
        let totals = store.view("s-1").unwrap().unwrap().usage.unwrap().totals;
        let totals = totals.unwrap();
        assert_eq!((totals.requests, totals.priced), (2, 1));
        assert_eq!(
            store
                .activity(None, 0)
                .weeks
                .last()
                .map(|week| week.cost_micros),
            Some(745)
        );
        store.lock().spent = [(1, 1_000_000)].into();
        assert_eq!(store.spent_last_day(), 0);
        store.add_spend(9);
        assert_eq!(store.lock().spent.len(), 1);
        drop(store);
        discard(&path);
    }

    #[test]
    fn token_totals_are_saved_without_another_change() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "One", None).unwrap();
        store
            .add_usage(
                "s-1",
                bh_types::Usage {
                    input_tokens: 12,
                    ..bh_types::Usage::default()
                },
                None,
            )
            .unwrap();
        store.save_usage().unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        let totals = store.view("s-1").unwrap().unwrap().usage.unwrap().totals;
        assert_eq!(totals.unwrap().usage.input_tokens, 12);
        drop(store);
        discard(&path);
    }

    #[test]
    fn a_file_from_a_newer_version_is_read_but_never_overwritten() {
        let path = scratch();
        let newer = r#"{"version":99,"sessions":[{"id":"s-1","title":"Future","created_at":1,"updated_at":1,"messages":[]},{"id":"old","title":"Old","created_at":1,"updated_at":1,"deleted_at":1,"messages":[]}]}"#;
        std::fs::write(&path, newer).unwrap();
        let store = Store::open(&path).unwrap();
        assert_eq!(store.list(10).unwrap()[0].title, "Future");
        assert!(matches!(
            store.create_session("s-2", "", None),
            Err(StoreError::TooNew(99))
        ));
        assert!(store.rename_session("s-1", "Past").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        drop(store);
        discard(&path);
    }

    #[test]
    fn a_saved_file_records_its_version() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "", None).unwrap();
        drop(store);
        let connection = rusqlite::Connection::open(&path).unwrap();
        let version: u32 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 2);
        connection.pragma_update(None, "user_version", 99).unwrap();
        drop(connection);
        let newer = Store::open(&path).unwrap();
        assert_eq!(newer.list(10).unwrap().len(), 1);
        assert!(matches!(
            newer.create_session("s-2", "", None),
            Err(StoreError::TooNew(99))
        ));
        drop(newer);
        discard(&path);
    }

    #[test]
    fn a_failed_save_does_not_change_the_in_memory_conversation() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "Original", None).unwrap();
        let blocker = rusqlite::Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(
            store
                .append_message("s-1", "Original", "user", "unsaved", None)
                .is_err()
        );
        assert!(store.view("s-1").unwrap().unwrap().messages.is_empty());
        drop(blocker);
        drop(store);
        let reopened = Store::open(&path).unwrap();
        assert!(reopened.view("s-1").unwrap().unwrap().messages.is_empty());
        drop(reopened);
        discard(&path);
    }

    #[test]
    fn purge_only_removes_the_selected_trash_entry_and_scrubs_recovery() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("keep", "Keep", None).unwrap();
        store.create_session("remove", "Remove", None).unwrap();
        store
            .append_message("remove", "Remove", "user", "private payload", None)
            .unwrap();
        assert!(store.purge("keep", 1).is_err());
        store.delete("remove").unwrap();
        let stamp = store.trash_entry("remove").unwrap().1;
        assert!(store.purge("remove", stamp - 1).is_err());
        store.restore("remove").unwrap();
        assert!(store.purge("remove", stamp).is_err());
        store.delete("remove").unwrap();
        let stamp = store.trash_entry("remove").unwrap().1;
        store.purge("remove", stamp).unwrap();
        assert!(store.purge("remove", stamp).is_err());
        drop(store);
        let backup = beside(&path, ".bak");
        for file in [&path, &backup] {
            let bytes = std::fs::read(file).unwrap();
            assert!(!bytes.windows(15).any(|window| window == b"private payload"));
        }
        let store = Store::open(&path).unwrap();
        assert!(store.restore("remove").is_err());
        assert!(store.view("keep").unwrap().is_some());
        drop(store);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(backup).unwrap();
    }
    #[test]
    fn a_deleted_session_leaves_the_list_and_can_be_restored() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store
            .append_message("s-1", "Kept", "user", "hi", None)
            .unwrap();
        store.create_session("s-2", "Other", None).unwrap();
        store.delete("s-1").unwrap();
        assert_eq!(store.list_deleted(10).unwrap()[0].id, "s-1");
        let listed: Vec<String> = store.list(10).unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(listed, vec!["s-2".to_owned()]);
        assert!(store.view("s-1").unwrap().is_none());
        drop(store);
        let reopened = Store::open(&path).unwrap();
        assert_eq!(reopened.list(10).unwrap().len(), 1);
        reopened.restore("s-1").unwrap();
        assert_eq!(reopened.list_deleted(10).unwrap(), Vec::new());
        assert_eq!(reopened.list(10).unwrap().len(), 2);
        assert_eq!(reopened.view("s-1").unwrap().unwrap().messages.len(), 1);
        assert!(reopened.restore("s-404").is_err());
        drop(reopened);
        discard(&path);
    }

    #[test]
    fn sessions_deleted_more_than_thirty_days_ago_are_purged_on_open() {
        let path = scratch();
        let now = super::now();
        let old = now - 31 * 24 * 60 * 60;
        let recent = now - 24 * 60 * 60;
        let file = format!(
            r#"{{"sessions":[{{"id":"s-old","title":"Old","created_at":1,"updated_at":1,"deleted_at":{old},"messages":[]}},{{"id":"s-recent","title":"Recent","created_at":1,"updated_at":1,"deleted_at":{recent},"messages":[]}},{{"id":"s-live","title":"Live","created_at":1,"updated_at":1,"messages":[]}}]}}"#
        );
        std::fs::write(&path, file).unwrap();
        let store = Store::open(&path).unwrap();
        let text = saved(&path);
        assert!(!text.contains("s-old"));
        assert!(text.contains("s-recent"));
        assert!(store.restore("s-old").is_err());
        store.restore("s-recent").unwrap();
        assert_eq!(store.list(10).unwrap().len(), 2);
        drop(store);
        discard(&path);
    }

    fn agent_message(index: usize) -> bh_types::ipc::AgentMessage {
        bh_types::ipc::AgentMessage {
            id: format!("m-{index}"),
            from_session: "s-inbox".to_owned(),
            from_run: "run-1".to_owned(),
            from_role: Some("researcher".to_owned()),
            to: "session".to_owned(),
            kind: "note".to_owned(),
            text: format!("m{index}"),
            created_at: i64::try_from(index).unwrap_or(0),
        }
    }

    #[test]
    fn agent_messages_round_trip_and_the_oldest_is_dropped_at_the_cap() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-inbox", "Inbox", None).unwrap();
        for index in 0..40 {
            store.push_inbox("s-inbox", agent_message(index)).unwrap();
        }
        let view = store.view("s-inbox").unwrap().unwrap();
        assert_eq!(view.inbox.len(), 32);
        assert_eq!(view.inbox[0].text, "m8");
        let taken = store.take_inbox("s-inbox").unwrap();
        assert_eq!(taken.len(), 32);
        assert_eq!(
            store.view("s-inbox").unwrap().unwrap().inbox,
            Vec::<bh_types::ipc::AgentMessage>::new()
        );
        drop(store);
        discard(&path);
    }

    #[test]
    fn only_a_session_without_messages_adopts_a_project() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store
            .append_message("s-talked", "Talked", "user", "hi", None)
            .unwrap();
        assert!(!store.adopt_project("s-talked", "p-1").unwrap());
        assert_eq!(store.view("s-talked").unwrap().unwrap().project, None);
        drop(store);
        discard(&path);
    }

    #[test]
    fn usage_throughput_and_a_pending_question_round_trip() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-meter", "Meter", None).unwrap();
        let usage = bh_types::ipc::RequestUsage {
            totals: None,
            cache: None,
            usage: Some(bh_types::Usage {
                input_tokens: 10,
                ..bh_types::Usage::default()
            }),
            context: None,
        };
        store
            .set_meter(
                "s-meter",
                Some(usage.clone()),
                Some(super::StoredThroughput {
                    tokens: 5,
                    elapsed_ms: 1_000,
                }),
            )
            .unwrap();
        store
            .set_pending_question(
                "s-meter",
                Some(super::PendingQuestion {
                    call_id: "q-1".to_owned(),
                    questions: Vec::new(),
                }),
            )
            .unwrap();
        let view = store.view("s-meter").unwrap().unwrap();
        assert_eq!(view.usage, Some(usage));
        assert_eq!(
            view.throughput,
            Some(super::StoredThroughput {
                tokens: 5,
                elapsed_ms: 1_000
            })
        );
        assert_eq!(
            view.pending_question.map(|question| question.call_id),
            Some("q-1".to_owned())
        );
        drop(store);
        discard(&path);
    }

    #[test]
    fn labels_are_cleaned_and_survive_a_restart() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("one", "One", None).unwrap();
        let tags = [" #Urgent ", "urgent", "", "back  end"].map(str::to_owned);
        store.set_labels("one", Some("  Work "), &tags).unwrap();
        assert!(store.set_labels("missing", None, &[]).is_err());
        drop(store);
        let store = Store::open(&path).unwrap();
        let kept = store.list(5).unwrap().remove(0);
        assert_eq!(kept.folder.as_deref(), Some("Work"));
        assert_eq!(kept.tags, ["Urgent", "back end"]);
        store.set_labels("one", Some(" "), &[]).unwrap();
        let cleared = store.list(5).unwrap().remove(0);
        assert_eq!((cleared.folder, cleared.tags.len()), (None, 0));
        drop(store);
        discard(&path);
    }

    #[test]
    fn history_stays_inside_the_active_project() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        for (id, project) in [("one", "a"), ("two", "b"), ("three", "a")] {
            store.create_session(id, id, Some(project)).unwrap();
            store
                .append_message(id, id, "user", "Searchable text", None)
                .unwrap();
        }
        assert_eq!(
            store
                .project_history("one", None, Some("SEARCHABLE"), 0)
                .len(),
            2
        );
        assert_eq!(
            store.project_history("one", Some("two"), None, 0),
            Vec::new()
        );
        store.delete("three").unwrap();
        assert_eq!(store.project_history("one", None, Some("text"), 0).len(), 1);
        drop(store);
        std::fs::remove_file(path).unwrap();
    }
}
