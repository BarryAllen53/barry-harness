#![allow(clippy::needless_pass_by_value)]

use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::{Mutex, PoisonError},
};

use serde::{Deserialize, Serialize};
use tauri::State;
use tokio_util::sync::CancellationToken;

use crate::commands::AppState;

pub const MAX_TASKS: usize = 8;
const MAX_UNREAD_PER_SESSION: usize = MAX_TASKS / 2;
const MAX_CLEARED_PER_SESSION: usize = 32;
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
}

struct Task {
    name: String,
    state: TaskState,
    output: String,
    cancel: CancellationToken,
    retention: Retention,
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

#[derive(Default)]
pub struct Registry {
    path: Option<PathBuf>,
    tasks: Mutex<Records>,
    cleared: Mutex<Cleared>,
    next: Mutex<u64>,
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
                            cancel: CancellationToken::new(),
                            retention: Retention::Disposable,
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
    pub fn has_room(&self, session: &str) -> bool {
        let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks.len() < MAX_TASKS || recyclable(&tasks, session).is_some()
    }

    pub fn begin(&self, session: &str, name: &str) -> Option<(String, CancellationToken)> {
        self.start(session, name, Retention::Disposable)
    }

    pub fn begin_background(&self, session: &str) -> Option<(String, CancellationToken)> {
        self.start(session, "task_background", Retention::UntilRead)
    }

    fn start(
        &self,
        session: &str,
        name: &str,
        retention: Retention,
    ) -> Option<(String, CancellationToken)> {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let mut cleared = self.cleared.lock().unwrap_or_else(PoisonError::into_inner);
        if retention == Retention::UntilRead {
            release_unread_over_cap(&mut tasks, &mut cleared, session);
        }
        if tasks.len() >= MAX_TASKS {
            let reusable = recyclable(&tasks, session)?;
            if let Some((owner, _)) = tasks.remove(&reusable) {
                remember_cleared(&mut cleared, &owner, reusable);
            }
        }
        drop(cleared);
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        *next += 1;
        let id = format!("task-{next}");
        let cancel = CancellationToken::new();
        tasks.insert(
            id.clone(),
            (
                session.to_owned(),
                Task {
                    name: name.to_owned(),
                    state: TaskState::Running,
                    output: String::new(),
                    cancel: cancel.clone(),
                    retention,
                },
            ),
        );
        drop(tasks);
        self.persist();
        Some((id, cancel))
    }

    pub fn output(&self, id: &str, text: &str) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((_, task)) = tasks.get_mut(id) else {
            return;
        };
        task.output.push_str(text);
        if task.output.len() > OUTPUT_CAP {
            let mut cut = task.output.len() - OUTPUT_CAP;
            while cut < task.output.len() && !task.output.is_char_boundary(cut) {
                cut += 1;
            }
            task.output.drain(..cut);
        }
    }

    pub fn exit(&self, id: &str, code: Option<i32>) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, task)) = tasks.get_mut(id)
            && task.state == TaskState::Running
        {
            task.state = TaskState::Exited { code };
        }
        drop(tasks);
        self.persist();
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
        drop(tasks);
        self.persist();
        true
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
        if tail == 0 || task.output.len() <= tail {
            return Ok(task.output.clone());
        }
        let mut cut = task.output.len() - tail;
        while cut < task.output.len() && !task.output.is_char_boundary(cut) {
            cut += 1;
        }
        Ok(task.output[cut..].to_owned())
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

#[tauri::command]
pub fn tasks_list(state: State<'_, AppState>, session: String) -> Vec<TaskView> {
    state.tasks().list(&session)
}

#[tauri::command]
pub fn task_output(
    state: State<'_, AppState>,
    session: String,
    id: String,
    tail: usize,
) -> Option<String> {
    state.tasks().read(&session, &id, tail).ok()
}

#[tauri::command]
pub fn task_stop(state: State<'_, AppState>, session: String, id: String) -> bool {
    state.tasks().stop(&session, &id)
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_CLEARED_PER_SESSION, MAX_TASKS, MAX_UNREAD_PER_SESSION, ReadMiss, Registry, TaskState,
        sequence,
    };

    #[test]
    fn a_session_starts_at_most_eight_tasks() {
        let registry = Registry::default();
        for index in 0..MAX_TASKS {
            assert!(registry.begin("s-1", &format!("task {index}")).is_some());
        }
        assert!(registry.begin("s-1", "one more").is_none());
        assert_eq!(registry.list("s-1").len(), MAX_TASKS);
    }

    #[test]
    fn a_full_registry_recycles_the_callers_own_finished_record_first() {
        let registry = Registry::default();
        let (other, _) = registry.begin("s-2", "older elsewhere").unwrap();
        registry.exit(&other, Some(0));
        let mut ids = Vec::new();
        for index in 1..MAX_TASKS {
            ids.push(registry.begin("s-1", &format!("task {index}")).unwrap().0);
        }
        registry.exit(&ids[0], Some(0));
        let next = registry.begin("s-1", "Agent: reviewer").unwrap().0;
        assert!(registry.read("s-2", &other, 0).is_ok());
        assert_ne!(next, ids[0]);
        assert!(registry.read("s-1", &ids[0], 0).is_err());
        assert_eq!(registry.list("s-1").len(), MAX_TASKS - 1);
        for id in &ids[1..] {
            assert!(registry.read("s-1", id, 0).is_ok());
        }
    }

    #[test]
    fn a_full_registry_recycles_a_finished_record_of_another_session() {
        let registry = Registry::default();
        for index in 0..MAX_TASKS {
            let (id, _) = registry.begin("s-other", &format!("task {index}")).unwrap();
            registry.exit(&id, Some(0));
        }
        let (id, _) = registry.begin("s-1", "Agent: reviewer").unwrap();
        assert_eq!(registry.list("s-1")[0].id, id);
        assert_eq!(registry.list("s-other").len(), MAX_TASKS - 1);
    }

    #[test]
    fn a_finished_background_record_survives_until_its_output_is_read() {
        let registry = Registry::default();
        let (background, _) = registry.begin_background("s-1").unwrap();
        registry.output(&background, "build finished");
        registry.exit(&background, Some(0));
        for _ in 0..MAX_TASKS {
            let (id, _) = registry.begin("s-1", "read_file").unwrap();
            registry.exit(&id, Some(0));
        }
        assert_eq!(
            registry.read("s-1", &background, 0).as_deref(),
            Ok("build finished")
        );
        for _ in 0..MAX_TASKS {
            let (id, _) = registry.begin("s-1", "read_file").unwrap();
            registry.exit(&id, Some(0));
        }
        assert!(registry.read("s-1", &background, 0).is_err());
    }

    #[test]
    fn reading_a_running_background_job_does_not_release_its_record() {
        let registry = Registry::default();
        let (background, _) = registry.begin_background("s-1").unwrap();
        assert!(registry.read("s-1", &background, 0).is_ok());
        registry.exit(&background, Some(0));
        for _ in 0..MAX_TASKS {
            let (id, _) = registry.begin("s-1", "read_file").unwrap();
            registry.exit(&id, Some(0));
        }
        assert!(registry.read("s-1", &background, 0).is_ok());
    }

    fn finished_background(registry: &Registry, session: &str, text: &str) -> String {
        let (id, _) = registry.begin_background(session).unwrap();
        registry.output(&id, text);
        registry.exit(&id, Some(0));
        id
    }

    #[test]
    fn unread_background_records_of_one_session_do_not_block_another_session() {
        let registry = Registry::default();
        for index in 0..MAX_TASKS {
            finished_background(&registry, "s-1", &format!("build {index}"));
        }
        assert!(registry.has_room("s-2"));
        assert!(registry.begin("s-2", "read_file").is_some());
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
        let pinned: Vec<String> = (0..MAX_TASKS)
            .map(|index| finished_background(&registry, owner(index), "done"))
            .collect();
        assert_eq!(
            registry.list("s-1").len() + registry.list("s-2").len(),
            MAX_TASKS
        );
        assert!(registry.has_room("s-3"));
        assert!(registry.begin("s-3", "read_file").is_some());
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
        for _ in 0..MAX_TASKS * 2 {
            let (id, _) = registry.begin("s-1", "read_file").unwrap();
            registry.exit(&id, Some(0));
        }
        let (other, _) = registry.begin("s-2", "read_file").unwrap();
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
    fn running_work_is_never_recycled_and_leaves_no_room() {
        let registry = Registry::default();
        for _ in 0..MAX_TASKS {
            registry.begin_background("s-1").unwrap();
        }
        assert!(!registry.has_room("s-2"));
        assert!(registry.begin("s-2", "read_file").is_none());
        assert!(registry.begin_background("s-1").is_none());
        assert_eq!(registry.list("s-1").len(), MAX_TASKS);
    }

    #[test]
    fn a_task_is_owned_by_its_session() {
        let registry = Registry::default();
        let (id, _) = registry.begin("s-1", "cargo test").unwrap();
        assert!(registry.read("s-2", &id, 0).is_err());
        assert!(!registry.stop("s-2", &id));
        assert_eq!(registry.list("s-2").len(), 0);
        assert!(registry.read("s-1", &id, 0).is_ok());
    }

    #[test]
    fn stopping_a_task_cancels_it_once() {
        let registry = Registry::default();
        let (id, cancel) = registry.begin("s-1", "cargo test").unwrap();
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
        let (id, _) = registry.begin("s-1", "cargo test").unwrap();
        assert!(registry.stop("s-1", &id));
        registry.exit(&id, Some(0));
        assert_eq!(registry.list("s-1")[0].state, TaskState::Stopped);
    }

    #[test]
    fn output_is_capped_and_can_be_read_from_the_end() {
        let registry = Registry::default();
        let (id, _) = registry.begin("s-1", "cargo test").unwrap();
        registry.output(&id, "start");
        registry.output(&id, &"x".repeat(70_000));
        registry.output(&id, "end");
        let bytes = registry.list("s-1")[0].bytes;
        assert!(bytes <= 64 * 1024, "{bytes}");
        let tail = registry.read("s-1", &id, 3).unwrap();
        assert_eq!(tail, "end");
    }

    #[test]
    fn finished_and_interrupted_runs_keep_their_status_after_restart() {
        let path = std::env::temp_dir().join(format!("bh-tasks-test-{}.json", std::process::id()));
        let first = Registry::new(path.clone());
        let (id, _) = first.begin("s-1", "cargo test").unwrap();
        first.exit(&id, Some(0));
        let (running, _) = first.begin("s-2", "still running").unwrap();
        let second = Registry::new(path.clone());
        let list = second.list("s-1");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].state, TaskState::Exited { code: Some(0) });
        assert_eq!(second.list("s-2")[0].id, running);
        assert_eq!(second.list("s-2")[0].state, TaskState::Stopped);
        let (next, _) = second.begin("s-1", "again").unwrap();
        assert_ne!(next, id);
        std::fs::remove_file(path).ok();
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
        let owned: Vec<String> = (0..MAX_TASKS)
            .map(|index| {
                let (id, _) = registry.begin("s-other", &format!("task {index}")).unwrap();
                registry.exit(&id, Some(0));
                id
            })
            .collect();
        registry.begin("s-1", "Agent: reviewer").unwrap();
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
        registry.begin("s-1", "a").unwrap();
        registry.begin("s-2", "b").unwrap();
        registry.forget_session("s-1");
        assert_eq!(registry.list("s-1").len(), 0);
        assert_eq!(registry.list("s-2").len(), 1);
    }
}
