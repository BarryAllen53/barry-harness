#![allow(clippy::needless_pass_by_value)]

use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
};

use serde::Serialize;
use tauri::State;
use tokio_util::sync::CancellationToken;

use crate::commands::AppState;

pub const MAX_TASKS: usize = 8;
const OUTPUT_CAP: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Running,
    Exited { code: Option<i32> },
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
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
    tasks: Mutex<BTreeMap<String, (String, Task)>>,
    next: Mutex<u64>,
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
    fn forgetting_a_session_drops_only_its_tasks() {
        let registry = Registry::default();
        registry.begin("s-1", "a").unwrap();
        registry.begin("s-2", "b").unwrap();
        registry.forget_session("s-1");
        assert_eq!(registry.list("s-1").len(), 0);
        assert_eq!(registry.list("s-2").len(), 1);
    }
}
