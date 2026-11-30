#![allow(clippy::needless_pass_by_value)]

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Mutex, PoisonError},
};

use serde::{Deserialize, Serialize};
use tauri::State;
use tokio_util::sync::CancellationToken;

use crate::commands::AppState;

pub const MAX_TASKS: usize = 8;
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

struct Task {
    name: String,
    state: TaskState,
    output: String,
    cancel: CancellationToken,
}

#[derive(Default)]
pub struct Registry {
    path: Option<PathBuf>,
    tasks: Mutex<BTreeMap<String, (String, Task)>>,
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
                            state: TaskState::Stopped,
                            output: String::new(),
                            cancel: CancellationToken::new(),
                        },
                    ),
                );
            }
        }
        Self {
            path: Some(path),
            tasks: Mutex::new(tasks),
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
        let sessions = {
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
            sessions
        };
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
    pub fn begin(&self, session: &str, name: &str) -> Option<(String, CancellationToken)> {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        if tasks.len() >= MAX_TASKS {
            return None;
        }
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

    pub fn read(&self, session: &str, id: &str, tail: usize) -> Option<String> {
        let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let (owner, task) = tasks.get(id)?;
        if owner != session {
            return None;
        }
        if tail == 0 || task.output.len() <= tail {
            return Some(task.output.clone());
        }
        let mut cut = task.output.len() - tail;
        while cut < task.output.len() && !task.output.is_char_boundary(cut) {
            cut += 1;
        }
        Some(task.output[cut..].to_owned())
    }

    pub fn forget_session(&self, session: &str) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks.retain(|_, (owner, _)| owner != session);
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
    state.tasks().read(&session, &id, tail)
}

#[tauri::command]
pub fn task_stop(state: State<'_, AppState>, session: String, id: String) -> bool {
    state.tasks().stop(&session, &id)
}

#[cfg(test)]
mod tests {
    use super::{MAX_TASKS, Registry, TaskState};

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
    fn a_task_is_owned_by_its_session() {
        let registry = Registry::default();
        let (id, _) = registry.begin("s-1", "cargo test").unwrap();
        assert!(registry.read("s-2", &id, 0).is_none());
        assert!(!registry.stop("s-2", &id));
        assert_eq!(registry.list("s-2").len(), 0);
        assert!(registry.read("s-1", &id, 0).is_some());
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
    fn a_recorded_run_is_listed_after_a_restart_as_stopped() {
        let path = std::env::temp_dir().join(format!("bh-tasks-test-{}.json", std::process::id()));
        let first = Registry::new(path.clone());
        let (id, _) = first.begin("s-1", "cargo test").unwrap();
        first.exit(&id, Some(0));
        let second = Registry::new(path.clone());
        let list = second.list("s-1");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].state, TaskState::Stopped);
        let (next, _) = second.begin("s-1", "again").unwrap();
        assert_ne!(next, id);
        std::fs::remove_file(path).ok();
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
