#![allow(clippy::needless_pass_by_value)]

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use bh_provider::SecretRedactor;
use bh_tools::Stream;
use serde::{Deserialize, Serialize};
use tauri::State;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::commands::AppState;

const RETAINED_RECORDS: usize = 32;
const MAX_UNREAD_PER_SESSION: usize = 16;
const MAX_CLEARED_PER_SESSION: usize = 64;
const OUTPUT_CAP: usize = 64 * 1024;
const DESCRIPTION_LIMIT: usize = 200;
const TAIL_LIMIT: usize = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Running,
    Exited { code: Option<i32> },
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskView {
    pub id: String,
    pub name: String,
    pub state: TaskState,
    pub bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub started_ms: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishedTask {
    pub session: String,
    pub id: String,
    pub description: Option<String>,
    pub command: Option<String>,
    pub state: TaskState,
    pub tail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingTask {
    pub id: String,
    pub label: String,
    revision: u64,
}

pub struct Hold {
    registry: Arc<Registry>,
    session: String,
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.registry.release(&self.session);
    }
}

type TerminalHook = Arc<dyn Fn(&str, bh_types::ipc::UiEvent) + Send + Sync>;

type FinishedHook = Arc<dyn Fn(FinishedTask) + Send + Sync>;
type ListHook = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Retention {
    Disposable,
    UntilRead,
    Transient,
}

struct Task {
    name: String,
    description: Option<String>,
    command: Option<String>,
    started_ms: u64,
    state: TaskState,
    output: String,
    dropped: usize,
    revision: u64,
    read_offset: usize,
    cancel: CancellationToken,
    retention: Retention,
    held: bool,
    undelivered: bool,
    input: Option<tokio::sync::mpsc::Sender<String>>,
    stdout: SecretRedactor,
    stderr: SecretRedactor,
}

struct Label {
    command: String,
    description: Option<String>,
}

impl Task {
    fn report(&self, session: &str, id: &str) -> FinishedTask {
        FinishedTask {
            session: session.to_owned(),
            id: id.to_owned(),
            description: self.description.clone(),
            command: self.command.clone(),
            state: self.state,
            tail: tail(&self.output, TAIL_LIMIT),
        }
    }

    fn view(&self, id: &str) -> TaskView {
        TaskView {
            id: id.to_owned(),
            name: self.name.clone(),
            state: self.state,
            bytes: self.output.len(),
            description: self.description.clone(),
            command: self.command.clone(),
            started_ms: self.started_ms,
        }
    }
    fn append(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.output.push_str(text);
        self.revision = self.revision.wrapping_add(1);
        if self.output.len() > OUTPUT_CAP {
            let mut cut = self.output.len() - OUTPUT_CAP;
            while cut < self.output.len() && !self.output.is_char_boundary(cut) {
                cut += 1;
            }
            self.output.drain(..cut);
            self.dropped = self.dropped.saturating_add(cut);
            self.read_offset = self.read_offset.saturating_sub(cut);
        }
    }

    fn flush(&mut self) -> [(Stream, String); 2] {
        let held = [
            (Stream::Stdout, self.stdout.finish()),
            (Stream::Stderr, self.stderr.finish()),
        ];
        for (_, text) in &held {
            self.append(text);
        }
        held
    }

    fn halt(&mut self) {
        self.cancel.cancel();
        self.input = None;
        self.state = TaskState::Stopped;
        self.revision = self.revision.wrapping_add(1);
    }

    fn finished(&self) -> bool {
        self.state != TaskState::Running
    }

    fn unread(&self) -> bool {
        self.finished() && self.retention == Retention::UntilRead
    }
}

fn sequence(id: &str) -> u64 {
    id.strip_prefix("task-")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(u64::MAX)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn tail(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut cut = text.len() - limit;
    while cut < text.len() && !text.is_char_boundary(cut) {
        cut += 1;
    }
    let mut kept = "[earlier output was cut]\n".to_owned();
    kept.push_str(&text[cut..]);
    kept
}

type Records = BTreeMap<String, (String, Task)>;

fn recyclable(tasks: &Records, session: &str) -> Option<String> {
    tasks
        .iter()
        .filter(|(_, (_, task))| task.finished())
        .min_by_key(|(id, (owner, task))| {
            (
                task.retention == Retention::UntilRead,
                owner != session,
                sequence(id),
            )
        })
        .map(|(id, _)| id.clone())
}

fn release_unread_over_cap(tasks: &mut Records, cleared: &mut Cleared, session: &str) {
    let mut unread: Vec<String> = tasks
        .iter()
        .filter(|(_, (owner, task))| owner == session && task.unread())
        .map(|(id, _)| id.clone())
        .collect();
    unread.sort_by_key(|id| sequence(id));
    let excess = (unread.len() + 1).saturating_sub(MAX_UNREAD_PER_SESSION);
    for id in unread.into_iter().take(excess) {
        tasks.remove(&id);
        remember_cleared(cleared, session, id);
    }
}

type Cleared = BTreeMap<String, VecDeque<String>>;

fn remember_cleared(cleared: &mut Cleared, session: &str, id: String) {
    let ids = cleared.entry(session.to_owned()).or_default();
    if ids.len() >= MAX_CLEARED_PER_SESSION {
        ids.pop_front();
    }
    ids.push_back(id);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadMiss {
    Unknown,
    Cleared,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskDelta {
    pub text: String,
    pub state: TaskState,
    pub dropped: usize,
}

#[derive(Default)]
pub struct Registry {
    path: Option<PathBuf>,
    tasks: Mutex<Records>,
    cleared: Mutex<Cleared>,
    deleted: Mutex<BTreeSet<String>>,
    holding: Mutex<BTreeSet<String>>,
    closing: AtomicBool,
    workers: TaskTracker,
    next: Mutex<u64>,
    changed: tokio::sync::Notify,
    finished: Mutex<Option<FinishedHook>>,
    terminal: std::sync::OnceLock<TerminalHook>,
    list_hook: std::sync::OnceLock<ListHook>,
}

#[derive(Default, Deserialize, Serialize)]
struct Stored {
    #[serde(default)]
    sessions: BTreeMap<String, Vec<TaskView>>,
}

impl Registry {
    pub fn new(path: PathBuf) -> Self {
        let stored = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Stored>(&bytes).ok())
            .unwrap_or_default();
        let mut tasks = BTreeMap::new();
        let mut highest = 0_u64;
        for (owner, views) in stored.sessions {
            for view in views {
                if let Some(number) = view
                    .id
                    .strip_prefix("task-")
                    .and_then(|value| value.parse::<u64>().ok())
                {
                    highest = highest.max(number);
                }
                tasks.insert(
                    view.id,
                    (
                        owner.clone(),
                        Task {
                            name: view.name,
                            description: view.description,
                            command: view.command,
                            started_ms: view.started_ms,
                            state: if view.state == TaskState::Running {
                                TaskState::Stopped
                            } else {
                                view.state
                            },
                            output: String::new(),
                            dropped: 0,
                            revision: 0,
                            read_offset: 0,
                            cancel: CancellationToken::new(),
                            retention: Retention::Disposable,
                            held: false,
                            undelivered: false,
                            input: None,
                            stdout: SecretRedactor::default(),
                            stderr: SecretRedactor::default(),
                        },
                    ),
                );
            }
        }
        Self {
            path: Some(path),
            tasks: Mutex::new(tasks),
            next: Mutex::new(highest),
            ..Self::default()
        }
    }

    pub fn from_environment() -> Self {
        let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
        Self::new(base.join("BarryHarness").join("tasks.json"))
    }

    fn persist(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let mut sessions: BTreeMap<String, Vec<TaskView>> = BTreeMap::new();
        for (id, (owner, task)) in tasks.iter() {
            if task.retention == Retention::Transient {
                continue;
            }
            sessions
                .entry(owner.clone())
                .or_default()
                .push(task.view(id));
        }
        let Ok(text) = serde_json::to_string(&Stored { sessions }) else {
            return;
        };
        if let Some(directory) = path.parent()
            && let Err(error) = std::fs::create_dir_all(directory)
        {
            tracing::warn!(%error, "the task record directory could not be created");
            return;
        }
        let temporary = path.with_extension("json.tmp");
        if let Err(error) =
            std::fs::write(&temporary, text).and_then(|()| std::fs::rename(&temporary, path))
        {
            tracing::warn!(%error, "the task records could not be saved");
        }
    }
}

impl Registry {
    pub fn begin(&self, session: &str, name: &str) -> (String, CancellationToken) {
        self.start(session, name, Retention::Disposable, None)
    }

    pub fn begin_transient(&self, session: &str, name: &str) -> (String, CancellationToken) {
        self.start(session, name, Retention::Transient, None)
    }

    pub fn begin_background(
        &self,
        session: &str,
        command: &str,
        description: Option<&str>,
    ) -> (String, CancellationToken) {
        let label = Label {
            command: bh_provider::redact_secrets(command),
            description: description
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(|text| {
                    bh_provider::redact_secrets(text)
                        .chars()
                        .take(DESCRIPTION_LIMIT)
                        .collect()
                }),
        };
        self.start(
            session,
            "task_background",
            Retention::UntilRead,
            Some(label),
        )
    }

    pub fn on_terminal(&self, hook: TerminalHook) {
        self.terminal.get_or_init(|| hook);
    }

    pub fn on_list_change(&self, hook: ListHook) {
        self.list_hook.get_or_init(|| hook);
    }

    fn refresh(&self, session: &str) {
        if let Some(hook) = self.list_hook.get() {
            hook(session);
        }
    }

    pub fn promote_suite(&self, id: &str, command: String) -> bool {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((session, task)) = tasks.get(id) else {
            return false;
        };
        if task.finished() || task.retention != Retention::Transient {
            return false;
        }
        let session = session.clone();
        release_unread_over_cap(
            &mut tasks,
            &mut self.cleared.lock().unwrap_or_else(PoisonError::into_inner),
            &session,
        );
        let task = &mut tasks.get_mut(id).expect("running tasks are retained").1;
        task.description = Some("Run the project test suite".to_owned());
        task.command = Some(bh_provider::redact_secrets(&command));
        task.retention = Retention::UntilRead;
        task.held = self.holds(&session);
        drop(tasks);
        self.persist();
        self.refresh(&session);
        true
    }

    pub fn terminal(&self, session: &str, event: bh_types::ipc::UiEvent) {
        if let Some(hook) = self.terminal.get() {
            hook(session, event);
        }
    }

    pub fn on_finished(&self, hook: FinishedHook) {
        *self.finished.lock().unwrap_or_else(PoisonError::into_inner) = Some(hook);
    }

    fn start(
        &self,
        session: &str,
        name: &str,
        retention: Retention,
        label: Option<Label>,
    ) -> (String, CancellationToken) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let cancel = CancellationToken::new();
        let refused = self.closing.load(Ordering::Acquire)
            || self
                .deleted
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(session);
        if refused {
            cancel.cancel();
            return (self.next_id(&tasks), cancel);
        }
        let mut cleared = self.cleared.lock().unwrap_or_else(PoisonError::into_inner);
        if retention == Retention::UntilRead {
            release_unread_over_cap(&mut tasks, &mut cleared, session);
        }
        if tasks.len() >= RETAINED_RECORDS
            && let Some(reusable) = recyclable(&tasks, session)
            && let Some((owner, _)) = tasks.remove(&reusable)
        {
            remember_cleared(&mut cleared, &owner, reusable);
        }
        drop(cleared);
        let id = self.next_id(&tasks);
        let persist = retention != Retention::Transient;
        tasks.insert(
            id.clone(),
            (
                session.to_owned(),
                Task {
                    name: name.to_owned(),
                    description: label.as_ref().and_then(|label| label.description.clone()),
                    command: label.as_ref().map(|label| label.command.clone()),
                    started_ms: now_ms(),
                    state: TaskState::Running,
                    output: String::new(),
                    dropped: 0,
                    revision: 0,
                    read_offset: 0,
                    cancel: cancel.clone(),
                    retention,
                    held: retention == Retention::UntilRead && self.holds(session),
                    undelivered: false,
                    input: None,
                    stdout: SecretRedactor::default(),
                    stderr: SecretRedactor::default(),
                },
            ),
        );
        drop(tasks);
        if persist {
            self.persist();
            self.refresh(session);
        }
        (id, cancel)
    }

    fn next_id(&self, tasks: &Records) -> String {
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            *next = next.wrapping_add(1).max(1);
            let id = format!("task-{next}");
            if !tasks.contains_key(&id) {
                return id;
            }
        }
    }

    pub fn spawn(
        &self,
        work: impl Future<Output = ()> + Send + 'static,
    ) -> tokio::task::JoinHandle<()> {
        self.workers.spawn(work)
    }

    pub async fn shutdown(&self, limit: Duration) {
        let mut sessions = BTreeSet::new();
        {
            let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
            self.closing.store(true, Ordering::Release);
            for (owner, task) in tasks.values_mut() {
                if !task.finished() {
                    task.halt();
                    sessions.insert(owner.clone());
                }
            }
        }
        if !sessions.is_empty() {
            self.persist();
            self.changed.notify_waiters();
            for session in &sessions {
                self.refresh(session);
            }
        }
        self.workers.close();
        if tokio::time::timeout(limit, self.workers.wait())
            .await
            .is_err()
        {
            tracing::warn!("some background commands did not stop in time");
        }
    }

    pub fn resume(&self) {
        self.workers.reopen();
        self.closing.store(false, Ordering::Release);
    }

    pub fn stream(&self, id: &str, stream: Stream, text: &str) -> String {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((_, task)) = tasks.get_mut(id) else {
            return String::new();
        };
        let text = match stream {
            Stream::Stdout => task.stdout.push(text),
            Stream::Stderr => task.stderr.push(text),
        };
        task.append(&text);
        drop(tasks);
        self.changed.notify_waiters();
        text
    }

    pub fn flush(&self, id: &str) -> Vec<(Stream, String)> {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((_, task)) = tasks.get_mut(id) else {
            return Vec::new();
        };
        let held = task.flush();
        drop(tasks);
        self.changed.notify_waiters();
        held.into_iter()
            .filter(|(_, text)| !text.is_empty())
            .collect()
    }

    pub fn output(&self, id: &str, text: &str) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((_, task)) = tasks.get_mut(id) else {
            return;
        };
        task.append(&bh_provider::redact_secrets(text));
        drop(tasks);
        self.changed.notify_waiters();
    }

    pub fn exit(&self, id: &str, code: Option<i32>) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let mut persist = None;
        let mut finished = None;
        if let Some((_, task)) = tasks.get_mut(id) {
            task.flush();
        }
        if let Some((owner, task)) = tasks.get_mut(id)
            && task.state == TaskState::Running
        {
            task.input = None;
            task.state = TaskState::Exited { code };
            task.revision = task.revision.wrapping_add(1);
            if task.retention != Retention::Transient {
                persist = Some(owner.clone());
            }
            if task.retention == Retention::UntilRead && task.command.is_some() {
                if task.held {
                    task.undelivered = true;
                } else {
                    finished = Some(task.report(owner, id));
                }
            }
        }
        drop(tasks);
        if let Some(session) = persist {
            self.persist();
            self.refresh(&session);
        }
        self.changed.notify_waiters();
        if let Some(finished) = finished {
            self.announce(finished);
        }
    }

    fn holds(&self, session: &str) -> bool {
        self.holding
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(session)
    }

    pub fn hold(self: &Arc<Self>, session: &str) -> Hold {
        self.holding
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session.to_owned());
        Hold {
            registry: Arc::clone(self),
            session: session.to_owned(),
        }
    }

    pub fn keep_running(&self, id: &str) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, task)) = tasks.get_mut(id) {
            task.held = false;
        }
    }

    pub fn pending(&self, session: &str) -> Vec<PendingTask> {
        let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks
            .iter()
            .filter(|(_, (owner, task))| owner == session && task.held && !task.finished())
            .map(|(id, (_, task))| PendingTask {
                id: id.clone(),
                label: task
                    .description
                    .as_ref()
                    .or(task.command.as_ref())
                    .unwrap_or(&task.name)
                    .clone(),
                revision: task.revision,
            })
            .collect()
    }

    pub fn take_finished(&self, session: &str) -> Vec<FinishedTask> {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks
            .iter_mut()
            .filter(|(_, (owner, task))| owner == session && task.undelivered)
            .map(|(id, (owner, task))| {
                task.undelivered = false;
                task.retention = Retention::Disposable;
                task.report(owner, id)
            })
            .collect()
    }

    fn release(&self, session: &str) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        self.holding
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session);
        let mut finished = Vec::new();
        for (id, (owner, task)) in tasks.iter_mut() {
            if owner == session {
                task.held = false;
                if std::mem::take(&mut task.undelivered) {
                    finished.push(task.report(owner, id));
                }
            }
        }
        drop(tasks);
        for task in finished {
            self.announce(task);
        }
    }

    fn announce(&self, finished: FinishedTask) {
        let hook = self
            .finished
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(hook) = hook {
            hook(finished);
        }
    }

    pub fn stop(&self, session: &str, id: &str) -> bool {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((owner, task)) = tasks.get_mut(id) else {
            return false;
        };
        if owner != session || task.state != TaskState::Running {
            return false;
        }
        task.halt();
        let persist = task.retention != Retention::Transient;
        drop(tasks);
        if persist {
            self.persist();
            self.refresh(session);
        }
        self.changed.notify_waiters();
        true
    }

    pub async fn monitor(
        &self,
        session: &str,
        id: &str,
        pattern: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        if pattern.trim().is_empty() || pattern.len() > 1024 {
            return Err("pattern must contain 1 to 1024 bytes of text".to_owned());
        }
        let deadline = Instant::now() + timeout;
        loop {
            let revision = {
                let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
                let (_, task) = tasks
                    .get(id)
                    .filter(|(owner, _)| owner == session)
                    .ok_or_else(|| "no such task in this session".to_owned())?;
                if let Some(index) = task.output.rfind(pattern) {
                    let before = tail(&task.output[..index], 300);
                    let after = task.output[index..].chars().take(1500).collect::<String>();
                    return Ok(format!("Matched in task {id}:\n{before}{after}"));
                }
                if task.finished() {
                    return Ok(format!(
                        "Task {id} ended without a match in retained output."
                    ));
                }
                task.revision
            };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || !self.changed_since(session, id, revision, remaining).await {
                return Ok(format!("No match before timeout for task {id}."));
            }
        }
    }

    pub fn wait_revision(&self, session: &str, id: &str) -> Option<u64> {
        let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks
            .get(id)
            .filter(|(owner, _)| owner == session)
            .filter(|(_, task)| task.read_offset == task.output.len())
            .map(|(_, task)| task.revision)
    }

    pub async fn changed_since(
        &self,
        session: &str,
        id: &str,
        seen: u64,
        timeout: Duration,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let notified = self.changed.notified();
            let progress = {
                let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
                tasks
                    .get(id)
                    .filter(|(owner, _)| owner == session)
                    .map(|(_, task)| (task.revision, task.state == TaskState::Running))
            };
            match progress {
                Some((revision, true)) if revision <= seen => {}
                Some(_) => return true,
                None => return false,
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            tokio::select! {
                () = notified => {}
                () = tokio::time::sleep(left) => return false,
            }
        }
    }

    pub fn attach_input(&self, id: &str, sender: tokio::sync::mpsc::Sender<String>) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, task)) = tasks.get_mut(id)
            && task.state == TaskState::Running
        {
            task.input = Some(sender);
        }
    }

    pub fn input(&self, session: &str, id: &str) -> Option<tokio::sync::mpsc::Sender<String>> {
        let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks
            .get(id)
            .filter(|(owner, _)| owner == session)
            .and_then(|(_, task)| task.input.clone())
    }

    pub fn list(&self, session: &str) -> Vec<TaskView> {
        let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks
            .iter()
            .filter(|(_, (owner, _))| owner == session)
            .map(|(id, (_, task))| task.view(id))
            .collect()
    }

    pub fn read(&self, session: &str, id: &str, tail: usize) -> Result<String, ReadMiss> {
        self.snapshot(session, id, tail, false)
    }

    pub fn read_for_model(&self, session: &str, id: &str, tail: usize) -> Result<String, ReadMiss> {
        self.snapshot(session, id, tail, true)
    }

    fn snapshot(
        &self,
        session: &str,
        id: &str,
        tail: usize,
        advance: bool,
    ) -> Result<String, ReadMiss> {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((owner, task)) = tasks.get_mut(id) else {
            return Err(self.miss(session, id));
        };
        if owner != session {
            return Err(ReadMiss::Unknown);
        }
        if task.state != TaskState::Running {
            task.retention = Retention::Disposable;
        }
        if advance {
            task.read_offset = task.output.len();
            task.undelivered = false;
        }
        let note = if task.dropped > 0 {
            format!(
                "[the first {} bytes of output were dropped]\n",
                task.dropped
            )
        } else {
            String::new()
        };
        let shown = if advance {
            bh_tools::plain_terminal_text(&task.output)
        } else {
            std::borrow::Cow::Borrowed(task.output.as_str())
        };
        if tail == 0 || shown.len() <= tail {
            return Ok(format!("{note}{shown}"));
        }
        let mut cut = shown.len() - tail;
        while cut < shown.len() && !shown.is_char_boundary(cut) {
            cut += 1;
        }
        Ok(format!("{note}{}", &shown[cut..]))
    }

    pub fn read_delta(&self, session: &str, id: &str) -> Result<TaskDelta, ReadMiss> {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((owner, task)) = tasks.get_mut(id) else {
            return Err(self.miss(session, id));
        };
        if owner != session {
            return Err(ReadMiss::Unknown);
        }
        if task.read_offset > task.output.len() {
            task.read_offset = 0;
        }
        let text = bh_tools::plain_terminal_text(&task.output[task.read_offset..]).into_owned();
        let dropped = if task.read_offset == 0 {
            task.dropped
        } else {
            0
        };
        task.read_offset = task.output.len();
        if task.state != TaskState::Running {
            task.retention = Retention::Disposable;
            task.undelivered = false;
        }
        Ok(TaskDelta {
            text,
            state: task.state,
            dropped,
        })
    }

    pub fn status(&self, session: &str, id: &str) -> Option<TaskState> {
        let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks
            .get(id)
            .filter(|(owner, _)| owner == session)
            .map(|(_, task)| task.state)
    }

    pub fn retain(&self, id: &str) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, task)) = tasks.get_mut(id) {
            task.retention = Retention::UntilRead;
        }
    }

    pub fn demote(&self, id: &str) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, task)) = tasks.get_mut(id) {
            task.retention = Retention::Disposable;
        }
    }

    fn miss(&self, session: &str, id: &str) -> ReadMiss {
        let cleared = self.cleared.lock().unwrap_or_else(PoisonError::into_inner);
        if cleared
            .get(session)
            .is_some_and(|ids| ids.iter().any(|cleared_id| cleared_id == id))
        {
            ReadMiss::Cleared
        } else {
            ReadMiss::Unknown
        }
    }

    pub fn restore_session(&self, session: &str) {
        self.deleted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session);
    }

    pub fn forget_session(&self, session: &str) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        self.deleted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session.to_owned());
        tasks.retain(|_, (owner, task)| {
            if owner == session {
                task.cancel.cancel();
                return false;
            }
            true
        });
        self.cleared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session);
        drop(tasks);
        self.changed.notify_waiters();
        self.persist();
    }
}

#[tauri::command(async)]
pub fn tasks_list(state: State<'_, AppState>, session: String) -> Vec<TaskView> {
    state.tasks().list(&session)
}

#[tauri::command(async)]
pub fn task_output(
    state: State<'_, AppState>,
    session: String,
    id: String,
    tail: usize,
) -> Option<String> {
    state.tasks().read(&session, &id, tail).ok()
}

#[tauri::command(async)]
pub fn task_stop(state: State<'_, AppState>, session: String, id: String) -> bool {
    state.tasks().stop(&session, &id)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::{
        DESCRIPTION_LIMIT, MAX_CLEARED_PER_SESSION, MAX_UNREAD_PER_SESSION, RETAINED_RECORDS,
        ReadMiss, Registry, Stream, TaskState, sequence,
    };

    fn announcements(
        registry: &Registry,
    ) -> std::sync::Arc<std::sync::Mutex<Vec<super::FinishedTask>>> {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&seen);
        registry.on_finished(std::sync::Arc::new(move |finished| {
            sink.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(finished);
        }));
        seen
    }

    #[test]
    fn a_finished_background_task_is_announced_with_its_description() {
        let registry = Registry::default();
        let seen = announcements(&registry);
        let long = "b".repeat(DESCRIPTION_LIMIT + 50);
        let (id, _) = registry.begin_background("s-1", "cargo build", Some(&long));
        registry.output(&id, "error: cannot find crate");
        registry.exit(&id, Some(101));
        let seen = seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].session, "s-1");
        assert_eq!(seen[0].id, id);
        assert_eq!(seen[0].state, TaskState::Exited { code: Some(101) });
        let expected = "b".repeat(DESCRIPTION_LIMIT);
        assert_eq!(seen[0].description.as_deref(), Some(expected.as_str()));
        assert_eq!(seen[0].command.as_deref(), Some("cargo build"));
        assert!(seen[0].tail.contains("cannot find crate"));
    }

    #[test]
    fn a_task_that_never_started_is_not_announced() {
        let registry = Registry::default();
        let seen = announcements(&registry);
        let (id, _) = registry.begin_background("s-1", "cargo build", Some("build"));
        registry.demote(&id);
        registry.output(&id, "the shell could not be written\n");
        registry.exit(&id, Some(1));
        let seen = seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(seen.is_empty());
        assert_eq!(registry.list("s-1").len(), 1);
        assert_eq!(
            registry.status("s-1", &id),
            Some(TaskState::Exited { code: Some(1) })
        );
    }

    #[test]
    fn a_stopped_or_transient_task_is_not_announced() {
        let registry = Registry::default();
        let seen = announcements(&registry);
        let (stopped, _) = registry.begin_background("s-1", "cargo test", None);
        assert!(registry.stop("s-1", &stopped));
        registry.exit(&stopped, None);
        let (transient, _) = registry.begin("s-1", "read_file");
        registry.exit(&transient, Some(0));
        let seen = seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(seen.is_empty());
    }

    #[test]
    fn a_session_can_start_any_number_of_tasks() {
        let registry = Registry::default();
        for index in 0..RETAINED_RECORDS * 10 {
            registry.begin("s-1", &format!("task {index}"));
        }
        assert_eq!(registry.list("s-1").len(), RETAINED_RECORDS * 10);
    }

    #[test]
    fn a_full_registry_recycles_the_callers_own_finished_record_first() {
        let registry = Registry::default();
        let (other, _) = registry.begin("s-2", "older elsewhere");
        registry.exit(&other, Some(0));
        let mut ids = Vec::new();
        for index in 1..RETAINED_RECORDS {
            ids.push(registry.begin("s-1", &format!("task {index}")).0);
        }
        registry.exit(&ids[0], Some(0));
        let next = registry.begin("s-1", "Agent: reviewer").0;
        assert!(registry.read("s-2", &other, 0).is_ok());
        assert_ne!(next, ids[0]);
        assert!(registry.read("s-1", &ids[0], 0).is_err());
        assert_eq!(registry.list("s-1").len(), RETAINED_RECORDS - 1);
        for id in &ids[1..] {
            assert!(registry.read("s-1", id, 0).is_ok());
        }
    }

    #[test]
    fn a_full_registry_recycles_a_finished_record_of_another_session() {
        let registry = Registry::default();
        for index in 0..RETAINED_RECORDS {
            let (id, _) = registry.begin("s-other", &format!("task {index}"));
            registry.exit(&id, Some(0));
        }
        let (id, _) = registry.begin("s-1", "Agent: reviewer");
        assert_eq!(registry.list("s-1")[0].id, id);
        assert_eq!(registry.list("s-other").len(), RETAINED_RECORDS - 1);
    }

    #[test]
    fn reading_delta_returns_only_output_added_since_the_previous_read() {
        let registry = Registry::default();
        let (id, _) = registry.begin("s-1", "task_background");
        registry.output(&id, "first\n");
        let first = registry.read_delta("s-1", &id).unwrap();
        assert_eq!(first.text, "first\n");
        registry.output(&id, "second\n");
        let second = registry.read_delta("s-1", &id).unwrap();
        assert_eq!(second.text, "second\n");
        let third = registry.read_delta("s-1", &id).unwrap();
        assert_eq!(third.text, "");
        registry.exit(&id, Some(7));
        let finished = registry.read_delta("s-1", &id).unwrap();
        assert_eq!(finished.text, "");
        assert_eq!(finished.state, TaskState::Exited { code: Some(7) });
    }

    #[test]
    fn a_timed_out_transient_task_can_be_retained_for_reading() {
        let registry = Registry::default();
        let (id, _) = registry.begin_transient("s-1", "run_shell");
        registry.output(&id, "partial output");
        let seen = announcements(&registry);
        registry.retain(&id);
        registry.exit(&id, Some(1));
        assert!(seen.lock().unwrap().is_empty());
        assert_eq!(
            registry.read("s-1", &id, 0).as_deref(),
            Ok("partial output")
        );
    }

    #[test]
    fn a_finished_background_record_survives_until_its_output_is_read() {
        let registry = Registry::default();
        let (background, _) = registry.begin_background("s-1", "cargo build", None);
        registry.output(&background, "build finished");
        registry.exit(&background, Some(0));
        for _ in 0..RETAINED_RECORDS {
            let (id, _) = registry.begin("s-1", "read_file");
            registry.exit(&id, Some(0));
        }
        assert_eq!(
            registry.read("s-1", &background, 0).as_deref(),
            Ok("build finished")
        );
        for _ in 0..RETAINED_RECORDS {
            let (id, _) = registry.begin("s-1", "read_file");
            registry.exit(&id, Some(0));
        }
        assert!(registry.read("s-1", &background, 0).is_err());
    }

    #[test]
    fn reading_a_running_background_job_does_not_release_its_record() {
        let registry = Registry::default();
        let (background, _) = registry.begin_background("s-1", "cargo build", None);
        assert!(registry.read("s-1", &background, 0).is_ok());
        registry.exit(&background, Some(0));
        for _ in 0..RETAINED_RECORDS {
            let (id, _) = registry.begin("s-1", "read_file");
            registry.exit(&id, Some(0));
        }
        assert!(registry.read("s-1", &background, 0).is_ok());
    }

    fn finished_background(registry: &Registry, session: &str, text: &str) -> String {
        let (id, _) = registry.begin_background(session, "cargo build", None);
        registry.output(&id, text);
        registry.exit(&id, Some(0));
        id
    }

    #[test]
    fn unread_background_records_of_one_session_do_not_block_another_session() {
        let registry = Registry::default();
        for index in 0..RETAINED_RECORDS {
            finished_background(&registry, "s-1", &format!("build {index}"));
        }
        registry.begin("s-2", "read_file");
        assert_eq!(registry.list("s-2").len(), 1);
    }

    #[test]
    fn unread_records_pinned_by_every_session_still_leave_room_for_another() {
        let registry = Registry::default();
        let owner = |index: usize| {
            if index.is_multiple_of(2) {
                "s-1"
            } else {
                "s-2"
            }
        };
        let pinned: Vec<String> = (0..RETAINED_RECORDS)
            .map(|index| finished_background(&registry, owner(index), "done"))
            .collect();
        assert_eq!(
            registry.list("s-1").len() + registry.list("s-2").len(),
            RETAINED_RECORDS
        );
        registry.begin("s-3", "read_file");
        assert!(registry.read("s-1", &pinned[0], 0).is_err());
        for (index, id) in pinned.iter().enumerate().skip(1) {
            assert!(registry.read(owner(index), id, 0).is_ok());
        }
    }

    #[test]
    fn a_session_keeps_its_unread_output_until_it_reaches_the_cap() {
        let registry = Registry::default();
        let kept: Vec<String> = (0..MAX_UNREAD_PER_SESSION)
            .map(|index| finished_background(&registry, "s-1", &format!("build {index}")))
            .collect();
        for _ in 0..RETAINED_RECORDS * 2 {
            let (id, _) = registry.begin("s-1", "read_file");
            registry.exit(&id, Some(0));
        }
        let (other, _) = registry.begin("s-2", "read_file");
        registry.exit(&other, Some(0));
        for (index, id) in kept.iter().enumerate() {
            assert_eq!(
                registry
                    .list("s-1")
                    .iter()
                    .find(|task| &task.id == id)
                    .map(|task| task.bytes),
                Some(format!("build {index}").len())
            );
        }
        let newest = finished_background(&registry, "s-1", "newest");
        assert!(registry.read("s-1", &kept[0], 0).is_err());
        for (index, id) in kept.iter().enumerate().skip(1) {
            assert_eq!(registry.read("s-1", id, 0), Ok(format!("build {index}")));
        }
        assert_eq!(registry.read("s-1", &newest, 0).as_deref(), Ok("newest"));
    }

    #[test]
    fn running_work_is_never_recycled_and_never_refuses_a_start() {
        let registry = Registry::default();
        for _ in 0..RETAINED_RECORDS {
            registry.begin_background("s-1", "cargo build", None);
        }
        registry.begin("s-2", "read_file");
        registry.begin_background("s-1", "cargo build", None);
        assert_eq!(registry.list("s-1").len(), RETAINED_RECORDS + 1);
        assert!(
            registry
                .list("s-1")
                .iter()
                .all(|task| task.state == TaskState::Running)
        );
    }

    #[test]
    fn a_task_is_owned_by_its_session() {
        let registry = Registry::default();
        let (id, _) = registry.begin("s-1", "cargo test");
        assert!(registry.read("s-2", &id, 0).is_err());
        assert!(!registry.stop("s-2", &id));
        assert_eq!(registry.list("s-2").len(), 0);
        assert!(registry.read("s-1", &id, 0).is_ok());
    }

    #[test]
    fn promotion_is_single_use_and_deleted_sessions_cancel_live_work() {
        let registry = Registry::default();
        let (id, token) = registry.begin_transient("a", "test_run");
        let (_, other) = registry.begin_background("b", "other", None);
        assert!(registry.promote_suite(&id, "cargo test".into()));
        assert!(!registry.promote_suite(&id, "second".into()));
        registry.forget_session("a");
        assert!(token.is_cancelled());
        assert!(!other.is_cancelled());
        assert_eq!(registry.list("a").len(), 0);
    }

    #[test]
    fn a_deleted_session_cannot_start_work_until_it_is_restored() {
        let registry = Registry::default();
        registry.forget_session("a");
        let (id, token) = registry.begin_background("a", "cargo build", None);
        assert!(token.is_cancelled());
        assert_eq!(registry.list("a").len(), 0);
        assert_eq!(registry.read("a", &id, 0), Err(ReadMiss::Unknown));
        assert!(!registry.begin("b", "other").1.is_cancelled());
        registry.restore_session("a");
        assert!(!registry.begin("a", "again").1.is_cancelled());
        assert_eq!(registry.list("a").len(), 1);
    }

    #[tokio::test]
    async fn shutdown_stops_running_work_and_waits_for_its_cleanup() {
        let registry = Arc::new(Registry::default());
        let seen = announcements(&registry);
        let (id, token) = registry.begin_background("a", "cargo build", None);
        let (done, _) = registry.begin_background("a", "cargo fmt", None);
        registry.exit(&done, Some(0));
        let cleaned = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker = Arc::clone(&registry);
        let mark = Arc::clone(&cleaned);
        let running = id.clone();
        registry.spawn(async move {
            token.cancelled().await;
            tokio::time::sleep(Duration::from_millis(30)).await;
            mark.store(true, std::sync::atomic::Ordering::Release);
            worker.exit(&running, None);
        });
        registry.shutdown(Duration::from_secs(5)).await;
        assert!(cleaned.load(std::sync::atomic::Ordering::Acquire));
        assert_eq!(registry.status("a", &id), Some(TaskState::Stopped));
        assert_eq!(
            registry.status("a", &done),
            Some(TaskState::Exited { code: Some(0) })
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert!(registry.begin("a", "late").1.is_cancelled());
        registry.resume();
        assert!(!registry.begin("a", "later").1.is_cancelled());
    }

    #[tokio::test]
    async fn every_reader_sees_redacted_output_even_when_streams_interleave() {
        let registry = Registry::default();
        let seen = announcements(&registry);
        let (id, _) = registry.begin_background("a", "deploy", None);
        let tail = "a1B2".repeat(10);
        let (first, second) = tail.split_at(12);
        let mut live = registry.stream(&id, Stream::Stdout, &format!("key ghp_{first}"));
        live.push_str(&registry.stream(&id, Stream::Stderr, "warning\n"));
        live.push_str(&registry.stream(&id, Stream::Stdout, &format!("{second}\nready gh")));
        for (_, text) in registry.flush(&id) {
            live.push_str(&text);
        }
        registry.output(&id, &format!("note sk-{tail}\n"));
        let matched = registry
            .monitor("a", &id, "ready", Duration::ZERO)
            .await
            .unwrap();
        let delta = registry.read_delta("a", &id).unwrap().text;
        let full = registry.read("a", &id, 0).unwrap();
        registry.exit(&id, Some(0));
        let notice = seen.lock().unwrap()[0].tail.clone();
        for text in [&live, &matched, &delta, &full, &notice] {
            assert!(!text.contains(first) && !text.contains(second), "{text}");
            assert!(text.contains("[REDACTED]"), "{text}");
            assert!(text.contains("warning"), "{text}");
        }
        assert!(live.ends_with("ready gh"), "{live}");
    }

    #[test]
    fn concurrent_starts_persist_unique_records_without_transient_tools() {
        let path = crate::test_dir::TestDir::new("bh-task-race");
        let registry = Registry::new(path.to_path_buf());
        registry.begin_transient("a", "read_file");
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| registry.begin_background("a", "build", None));
            }
        });
        assert_eq!(Registry::new(path.to_path_buf()).list("a").len(), 8);
    }

    #[test]
    fn stopping_a_task_cancels_it_once() {
        let registry = Registry::default();
        let (id, cancel) = registry.begin("s-1", "cargo test");
        assert!(!cancel.is_cancelled());
        let (sender, _rx) = tokio::sync::mpsc::channel(1);
        registry.attach_input(&id, sender.clone());
        assert!(registry.input("s-1", &id).is_some());
        assert!(registry.stop("s-1", &id));
        registry.attach_input(&id, sender);
        assert!(registry.input("s-1", &id).is_none());
        assert!(cancel.is_cancelled());
        assert!(!registry.stop("s-1", &id));
        registry.exit(&id, Some(1));
        assert_eq!(registry.list("s-1")[0].state, TaskState::Stopped);
    }

    #[test]
    fn an_exit_after_a_stop_keeps_the_stopped_state() {
        let registry = Registry::default();
        let (id, _) = registry.begin("s-1", "cargo test");
        assert!(registry.stop("s-1", &id));
        registry.exit(&id, Some(0));
        assert_eq!(registry.list("s-1")[0].state, TaskState::Stopped);
    }

    #[test]
    fn output_is_capped_and_can_be_read_from_the_end() {
        let registry = Registry::default();
        let (id, _) = registry.begin("s-1", "cargo test");
        registry.output(&id, "start");
        registry.output(&id, &"x".repeat(70_000));
        registry.output(&id, "end");
        let bytes = registry.list("s-1")[0].bytes;
        assert!(bytes <= 64 * 1024, "{bytes}");
        let tail = registry.read("s-1", &id, 3).unwrap();
        assert!(tail.ends_with("end"), "{tail}");
        assert!(tail.contains("bytes of output were dropped"), "{tail}");
    }

    #[test]
    fn finished_and_interrupted_runs_keep_their_status_after_restart() {
        let directory = crate::test_dir::TestDir::new("bh-tasks-test");
        let path = directory.to_path_buf();
        let first = Registry::new(path.clone());
        let (id, _) = first.begin("s-1", "cargo test");
        first.exit(&id, Some(0));
        let (running, _) = first.begin("s-2", "still running");
        let second = Registry::new(path.clone());
        let list = second.list("s-1");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].state, TaskState::Exited { code: Some(0) });
        assert_eq!(second.list("s-2")[0].id, running);
        assert_eq!(second.list("s-2")[0].state, TaskState::Stopped);
        let (next, _) = second.begin("s-1", "again");
        assert_ne!(next, id);
    }

    #[test]
    fn a_record_released_by_the_unread_cap_reads_as_cleared() {
        let registry = Registry::default();
        let kept: Vec<String> = (0..MAX_UNREAD_PER_SESSION)
            .map(|index| finished_background(&registry, "s-1", &format!("build {index}")))
            .collect();
        finished_background(&registry, "s-1", "newest");
        assert_eq!(registry.read("s-1", &kept[0], 0), Err(ReadMiss::Cleared));
        assert_eq!(registry.read("s-2", &kept[0], 0), Err(ReadMiss::Unknown));
        assert_eq!(registry.read("s-1", "task-999", 0), Err(ReadMiss::Unknown));
    }

    #[test]
    fn a_record_recycled_for_another_session_reads_as_cleared_for_its_owner() {
        let registry = Registry::default();
        let owned: Vec<String> = (0..RETAINED_RECORDS)
            .map(|index| {
                let (id, _) = registry.begin("s-other", &format!("task {index}"));
                registry.exit(&id, Some(0));
                id
            })
            .collect();
        registry.begin("s-1", "Agent: reviewer");
        assert_eq!(
            registry.read("s-other", &owned[0], 0),
            Err(ReadMiss::Cleared)
        );
        assert_eq!(registry.read("s-1", &owned[0], 0), Err(ReadMiss::Unknown));
        registry.forget_session("s-other");
        assert_eq!(
            registry.read("s-other", &owned[0], 0),
            Err(ReadMiss::Unknown)
        );
    }

    #[test]
    fn only_the_most_recently_cleared_ids_are_remembered() {
        let registry = Registry::default();
        let first = finished_background(&registry, "s-1", "first");
        for _ in 0..MAX_CLEARED_PER_SESSION + MAX_UNREAD_PER_SESSION {
            finished_background(&registry, "s-1", "later");
        }
        assert_eq!(registry.read("s-1", &first, 0), Err(ReadMiss::Unknown));
        let second = format!("task-{}", sequence(&first) + 1);
        assert_eq!(registry.read("s-1", &second, 0), Err(ReadMiss::Cleared));
    }

    #[test]
    fn forgetting_a_session_drops_only_its_tasks() {
        let registry = Registry::default();
        registry.begin("s-1", "a");
        registry.begin("s-2", "b");
        registry.forget_session("s-1");
        assert_eq!(registry.list("s-1").len(), 0);
        assert_eq!(registry.list("s-2").len(), 1);
    }

    #[test]
    fn a_held_session_keeps_results_for_the_turn_and_announces_only_what_was_not_read() {
        let registry = Arc::new(Registry::default());
        let announced = announcements(&registry);
        let (earlier, _) = registry.begin_background("s-1", "npm run dev", None);
        let hold = registry.hold("s-1");
        let (build, _) = registry.begin_background("s-1", "gradlew assemble", Some("Build"));
        let (server, _) = registry.begin_background("s-1", "vite", None);
        let (read, _) = registry.begin_background("s-1", "cargo test", None);
        let (late, _) = registry.begin_background("s-1", "deploy", None);
        registry.keep_running(&server);
        let pending = registry.pending("s-1");
        assert_eq!(pending.len(), 3);
        assert_eq!(pending[0].label, "Build");
        assert!(
            pending
                .iter()
                .all(|task| task.id != earlier && task.id != server)
        );
        registry.output(&build, "BUILD SUCCESSFUL");
        registry.exit(&build, Some(0));
        registry.read("s-1", &build, 0).unwrap();
        let taken = registry.take_finished("s-1");
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].id, build);
        assert!(taken[0].tail.contains("SUCCESSFUL"));
        assert!(registry.take_finished("s-1").is_empty());
        registry.exit(&read, Some(0));
        registry.read_delta("s-1", &read).unwrap();
        registry.exit(&late, Some(1));
        assert!(announced.lock().unwrap().is_empty());
        drop(hold);
        let ids: Vec<_> = announced
            .lock()
            .unwrap()
            .iter()
            .map(|task| task.id.clone())
            .collect();
        assert_eq!(ids, [late]);
        registry.exit(&server, Some(0));
        assert_eq!(announced.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn waiting_wakes_as_soon_as_output_arrives() {
        let registry = Arc::new(Registry::default());
        let (id, _) = registry.begin_background("s-1", "cargo build", None);
        let seen = registry.wait_revision("s-1", &id).unwrap();
        let writer = Arc::clone(&registry);
        let written = id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            writer.output(&written, "build started\n");
        });
        let started = Instant::now();
        let changed = registry
            .changed_since("s-1", &id, seen, Duration::from_secs(5))
            .await;
        assert!(changed);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(
            registry
                .read("s-1", &id, 0)
                .unwrap()
                .contains("build started")
        );
    }

    #[test]
    fn waiting_skips_the_delay_for_unread_output() {
        let registry = Registry::default();
        let (id, _) = registry.begin_background("s-1", "cargo build", None);
        registry.output(&id, "initial");
        registry.read("s-1", &id, 0).unwrap();
        assert!(registry.wait_revision("s-1", &id).is_none());
        registry.read_for_model("s-1", &id, 0).unwrap();
        assert!(registry.wait_revision("s-1", &id).is_some());
        registry.output(&id, "ready");
        assert!(registry.wait_revision("s-1", &id).is_none());
        registry.read_delta("s-1", &id).unwrap();
        assert!(registry.wait_revision("s-1", &id).is_some());
    }

    #[tokio::test]
    async fn waiting_times_out_without_new_output() {
        let registry = Registry::default();
        let (id, _) = registry.begin_background("s-1", "cargo build", None);
        let seen = registry.wait_revision("s-1", &id).unwrap();
        assert!(
            !registry
                .changed_since("s-1", &id, seen, Duration::from_millis(40))
                .await
        );
    }

    #[tokio::test]
    async fn waiting_wakes_when_the_task_exits() {
        let registry = Arc::new(Registry::default());
        let (id, _) = registry.begin_background("s-1", "cargo build", None);
        let seen = registry.wait_revision("s-1", &id).unwrap();
        let writer = Arc::clone(&registry);
        let ended = id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            writer.exit(&ended, Some(0));
        });
        assert!(
            registry
                .changed_since("s-1", &id, seen, Duration::from_secs(5))
                .await
        );
    }
    #[tokio::test]
    async fn monitors_match_across_writes_without_consuming_output() {
        let registry = Registry::default();
        let (id, _) = registry.begin("one", "watch");
        registry.output(&id, "ser");
        let (result, ()) = tokio::join!(
            registry.monitor(
                "one",
                &id,
                "server ready",
                std::time::Duration::from_secs(2)
            ),
            async {
                tokio::task::yield_now().await;
                registry.output(&id, "ver ready");
            }
        );
        assert!(result.unwrap().contains("server ready"));
        assert!(
            registry
                .monitor("two", &id, "server", std::time::Duration::ZERO)
                .await
                .is_err()
        );
        assert!(registry.wait_revision("one", &id).is_none());
    }
}
