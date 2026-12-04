#![allow(clippy::needless_pass_by_value)]

use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tauri::State;
use tokio_util::sync::CancellationToken;

use crate::commands::AppState;

const RETAINED_RECORDS: usize = 32;
const MAX_UNREAD_PER_SESSION: usize = 16;
const MAX_CLEARED_PER_SESSION: usize = 64;
const OUTPUT_CAP: usize = 64 * 1024;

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
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Retention {
    Disposable,
    UntilRead,
    Transient,
}

struct Task {
    name: String,
    state: TaskState,
    output: String,
    dropped: usize,
    revision: u64,
    read_offset: usize,
    cancel: CancellationToken,
    retention: Retention,
    input: Option<tokio::sync::mpsc::UnboundedSender<String>>,
}

impl Task {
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
    next: Mutex<u64>,
    changed: tokio::sync::Notify,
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
                            input: None,
                        },
                    ),
                );
            }
        }
        Self {
            path: Some(path),
            tasks: Mutex::new(tasks),
            cleared: Mutex::new(BTreeMap::new()),
            next: Mutex::new(highest),
            changed: tokio::sync::Notify::new(),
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
            sessions.entry(owner.clone()).or_default().push(TaskView {
                id: id.clone(),
                name: task.name.clone(),
                state: task.state,
                bytes: task.output.len(),
            });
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
        self.start(session, name, Retention::Disposable)
    }

    pub fn begin_transient(&self, session: &str, name: &str) -> (String, CancellationToken) {
        self.start(session, name, Retention::Transient)
    }

    pub fn begin_background(&self, session: &str) -> (String, CancellationToken) {
        self.start(session, "task_background", Retention::UntilRead)
    }

    fn start(
        &self,
        session: &str,
        name: &str,
        retention: Retention,
    ) -> (String, CancellationToken) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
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
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        *next += 1;
        let id = format!("task-{next}");
        let cancel = CancellationToken::new();
        let persist = retention != Retention::Transient;
        tasks.insert(
            id.clone(),
            (
                session.to_owned(),
                Task {
                    name: name.to_owned(),
                    state: TaskState::Running,
                    output: String::new(),
                    dropped: 0,
                    revision: 0,
                    read_offset: 0,
                    cancel: cancel.clone(),
                    retention,
                    input: None,
                },
            ),
        );
        drop(tasks);
        if persist {
            self.persist();
        }
        (id, cancel)
    }

    pub fn output(&self, id: &str, text: &str) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((_, task)) = tasks.get_mut(id) else {
            return;
        };
        task.output.push_str(text);
        task.revision = task.revision.wrapping_add(1);
        if task.output.len() > OUTPUT_CAP {
            let mut cut = task.output.len() - OUTPUT_CAP;
            while cut < task.output.len() && !task.output.is_char_boundary(cut) {
                cut += 1;
            }
            task.output.drain(..cut);
            task.dropped = task.dropped.saturating_add(cut);
            task.read_offset = task.read_offset.saturating_sub(cut);
        }
        drop(tasks);
        self.changed.notify_one();
    }

    pub fn exit(&self, id: &str, code: Option<i32>) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let mut persist = false;
        if let Some((_, task)) = tasks.get_mut(id)
            && task.state == TaskState::Running
        {
            task.state = TaskState::Exited { code };
            task.revision = task.revision.wrapping_add(1);
            persist = task.retention != Retention::Transient;
        }
        drop(tasks);
        if persist {
            self.persist();
        }
        self.changed.notify_one();
    }

    pub fn stop(&self, session: &str, id: &str) -> bool {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((owner, task)) = tasks.get_mut(id) else {
            return false;
        };
        if owner != session || task.state != TaskState::Running {
            return false;
        }
        task.cancel.cancel();
        task.state = TaskState::Stopped;
        task.revision = task.revision.wrapping_add(1);
        let persist = task.retention != Retention::Transient;
        drop(tasks);
        if persist {
            self.persist();
        }
        self.changed.notify_one();
        true
    }

    pub fn revision(&self, session: &str, id: &str) -> Option<u64> {
        let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks
            .get(id)
            .filter(|(owner, _)| owner == session)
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

    pub fn attach_input(&self, id: &str, sender: tokio::sync::mpsc::UnboundedSender<String>) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, task)) = tasks.get_mut(id) {
            task.input = Some(sender);
        }
    }

    pub fn input(
        &self,
        session: &str,
        id: &str,
    ) -> Option<tokio::sync::mpsc::UnboundedSender<String>> {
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
            .map(|(id, (_, task))| TaskView {
                id: id.clone(),
                name: task.name.clone(),
                state: task.state,
                bytes: task.output.len(),
            })
            .collect()
    }

    pub fn read(&self, session: &str, id: &str, tail: usize) -> Result<String, ReadMiss> {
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
        let note = if task.dropped > 0 {
            format!(
                "[the first {} bytes of output were dropped]\n",
                task.dropped
            )
        } else {
            String::new()
        };
        if tail == 0 || task.output.len() <= tail {
            return Ok(format!("{note}{}", task.output));
        }
        let mut cut = task.output.len() - tail;
        while cut < task.output.len() && !task.output.is_char_boundary(cut) {
            cut += 1;
        }
        Ok(format!("{note}{}", &task.output[cut..]))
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
        let text = task.output[task.read_offset..].to_owned();
        let dropped = if task.read_offset == 0 {
            task.dropped
        } else {
            0
        };
        task.read_offset = task.output.len();
        if task.state != TaskState::Running {
            task.retention = Retention::Disposable;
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

    #[cfg(test)]
    pub fn forget_session(&self, session: &str) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks.retain(|_, (owner, _)| owner != session);
        self.cleared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session);
        drop(tasks);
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
        MAX_CLEARED_PER_SESSION, MAX_UNREAD_PER_SESSION, RETAINED_RECORDS, ReadMiss, Registry,
        TaskState, sequence,
    };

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
        registry.retain(&id);
        registry.exit(&id, Some(1));
        assert_eq!(
            registry.read("s-1", &id, 0).as_deref(),
            Ok("partial output")
        );
    }

    #[test]
    fn a_finished_background_record_survives_until_its_output_is_read() {
        let registry = Registry::default();
        let (background, _) = registry.begin_background("s-1");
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
        let (background, _) = registry.begin_background("s-1");
        assert!(registry.read("s-1", &background, 0).is_ok());
        registry.exit(&background, Some(0));
        for _ in 0..RETAINED_RECORDS {
            let (id, _) = registry.begin("s-1", "read_file");
            registry.exit(&id, Some(0));
        }
        assert!(registry.read("s-1", &background, 0).is_ok());
    }

    fn finished_background(registry: &Registry, session: &str, text: &str) -> String {
        let (id, _) = registry.begin_background(session);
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
            registry.begin_background("s-1");
        }
        registry.begin("s-2", "read_file");
        registry.begin_background("s-1");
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
    fn stopping_a_task_cancels_it_once() {
        let registry = Registry::default();
        let (id, cancel) = registry.begin("s-1", "cargo test");
        assert!(!cancel.is_cancelled());
        assert!(registry.stop("s-1", &id));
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

    #[tokio::test]
    async fn waiting_wakes_as_soon_as_output_arrives() {
        let registry = Arc::new(Registry::default());
        let (id, _) = registry.begin_background("s-1");
        let seen = registry.revision("s-1", &id).unwrap();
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

    #[tokio::test]
    async fn waiting_times_out_without_new_output() {
        let registry = Registry::default();
        let (id, _) = registry.begin_background("s-1");
        let seen = registry.revision("s-1", &id).unwrap();
        assert!(
            !registry
                .changed_since("s-1", &id, seen, Duration::from_millis(40))
                .await
        );
    }

    #[tokio::test]
    async fn waiting_wakes_when_the_task_exits() {
        let registry = Arc::new(Registry::default());
        let (id, _) = registry.begin_background("s-1");
        let seen = registry.revision("s-1", &id).unwrap();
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
}
