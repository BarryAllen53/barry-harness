#![allow(clippy::needless_pass_by_value)]

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Mutex, PoisonError},
};

use bh_types::ipc::{ErrorEnvelope, TodoItem, TodoStatus};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::commands::AppState;

pub const MAX_ITEMS: usize = 100;
pub const MAX_TEXT: usize = 500;

#[derive(Default)]
pub struct Todos {
    path: Option<PathBuf>,
    lists: Mutex<BTreeMap<String, Vec<TodoItem>>>,
    edited: Mutex<BTreeSet<String>>,
    unreadable: bool,
}

#[derive(Default, Deserialize, Serialize)]
struct Stored {
    #[serde(default)]
    lists: BTreeMap<String, Vec<TodoItem>>,
}

#[derive(Deserialize)]
struct Incoming {
    items: Vec<IncomingItem>,
}

#[derive(Deserialize)]
struct IncomingItem {
    text: String,
    status: TodoStatus,
}

impl Todos {
    pub fn new(path: PathBuf) -> Self {
        let (lists, unreadable) = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Stored>(&bytes) {
                Ok(stored) => (stored.lists, false),
                Err(_) => (BTreeMap::new(), true),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (BTreeMap::new(), false),
            Err(_) => (BTreeMap::new(), true),
        };
        Self {
            path: Some(path),
            lists: Mutex::new(lists),
            edited: Mutex::default(),
            unreadable,
        }
    }

    pub fn from_environment() -> Self {
        let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
        Self::new(base.join("BarryHarness").join("todos.json"))
    }

    fn save(&self, lists: &BTreeMap<String, Vec<TodoItem>>) -> Result<(), String> {
        if self.unreadable {
            return Err("The saved task lists could not be read and were left unchanged. Restart Barry after checking the task list file.".to_owned());
        }
        let Some(path) = &self.path else {
            return Ok(());
        };
        let stored = Stored {
            lists: lists.clone(),
        };
        let text = serde_json::to_string(&stored).map_err(|error| error.to_string())?;
        if let Some(directory) = path.parent()
            && let Err(error) = std::fs::create_dir_all(directory)
        {
            tracing::warn!(%error, "the task list directory could not be created");
            return Err(format!("The task list could not be saved: {error}"));
        }
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, text)
            .and_then(|()| std::fs::rename(&temporary, path))
            .map_err(|error| format!("The task list could not be saved: {error}"))
    }
}

impl Todos {
    pub fn replace(&self, session: &str, arguments: &str) -> Result<Vec<TodoItem>, String> {
        let incoming: Incoming = serde_json::from_str(arguments)
            .map_err(|_| "the task list is not the expected JSON object".to_owned())?;
        self.store(session, incoming)
    }

    pub fn edit(&self, session: &str, items: Vec<TodoItem>) -> Result<Vec<TodoItem>, String> {
        let items = items
            .into_iter()
            .map(|item| IncomingItem {
                text: item.text,
                status: item.status,
            })
            .collect();
        let items = self.store(session, Incoming { items })?;
        self.edited
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session.to_owned());
        Ok(items)
    }

    pub fn take_edit(&self, session: &str) -> Option<String> {
        let edited = self
            .edited
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session);
        if !edited {
            return None;
        }
        let mut note = "The user changed the task list. This is the current list; follow it in this order, drop steps that are gone and leave finished steps alone.".to_owned();
        let items = self.list(session);
        if items.is_empty() {
            note.push_str("\nThe list is empty now.");
        }
        for item in items {
            let state = match item.status {
                TodoStatus::Pending => "to do",
                TodoStatus::InProgress => "in progress",
                TodoStatus::Completed => "done",
            };
            note.push_str("\n- [");
            note.push_str(state);
            note.push_str("] ");
            note.push_str(&item.text);
        }
        Some(note)
    }

    fn store(&self, session: &str, incoming: Incoming) -> Result<Vec<TodoItem>, String> {
        if incoming.items.len() > MAX_ITEMS {
            return Err(format!(
                "the task list has {} items; the limit is {MAX_ITEMS}",
                incoming.items.len()
            ));
        }
        let mut items = Vec::with_capacity(incoming.items.len());
        for item in incoming.items {
            let text = item.text.trim();
            if text.is_empty() {
                return Err("a task needs a name".to_owned());
            }
            if text.chars().count() > MAX_TEXT {
                return Err(format!("a task name is longer than {MAX_TEXT} characters"));
            }
            items.push(TodoItem {
                text: text.to_owned(),
                status: item.status,
            });
        }
        let mut lists = self.lists.lock().unwrap_or_else(PoisonError::into_inner);
        let mut updated = lists.clone();
        updated.insert(session.to_owned(), items.clone());
        self.save(&updated)?;
        *lists = updated;
        Ok(items)
    }

    pub fn list(&self, session: &str) -> Vec<TodoItem> {
        self.lists
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(session)
            .cloned()
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub fn forget(&self, session: &str) {
        let mut lists = self.lists.lock().unwrap_or_else(PoisonError::into_inner);
        let mut updated = lists.clone();
        updated.remove(session);
        match self.save(&updated) {
            Ok(()) => *lists = updated,
            Err(error) => tracing::warn!(%error, "task list was not removed"),
        }
    }
}

#[tauri::command(async)]
pub fn todos_list(state: State<'_, AppState>, session: String) -> Vec<TodoItem> {
    state.todos().list(&session)
}

#[tauri::command(async)]
pub fn todos_set(
    state: State<'_, AppState>,
    session: String,
    items: Vec<TodoItem>,
) -> Result<Vec<TodoItem>, ErrorEnvelope> {
    state
        .todos()
        .edit(&session, items)
        .map_err(|error| crate::errors::invalid_request(&error, "todos"))
}

#[cfg(test)]
mod tests {
    use bh_types::ipc::TodoStatus;

    use super::{MAX_ITEMS, Todos};

    fn item(text: &str, status: &str) -> String {
        format!(r#"{{"text":"{text}","status":"{status}"}}"#)
    }

    #[test]
    fn a_list_replaces_the_previous_one_for_its_session_only() {
        let todos = Todos::default();
        let first = format!(r#"{{"items":[{}]}}"#, item("Read the file", "in_progress"));
        let second = format!(
            r#"{{"items":[{},{}]}}"#,
            item("Read the file", "completed"),
            item("Write the patch", "pending")
        );
        assert_eq!(todos.replace("s-1", &first).unwrap().len(), 1);
        assert_eq!(todos.replace("s-1", &second).unwrap().len(), 2);
        assert_eq!(todos.list("s-2").len(), 0);
        assert_eq!(todos.list("s-1")[0].status, TodoStatus::Completed);
    }

    #[test]
    fn an_empty_list_clears_the_session() {
        let todos = Todos::default();
        let list = format!(r#"{{"items":[{}]}}"#, item("One", "pending"));
        todos.replace("s-1", &list).unwrap();
        todos.replace("s-1", r#"{"items":[]}"#).unwrap();
        assert_eq!(todos.list("s-1").len(), 0);
    }

    #[test]
    fn more_than_the_limit_is_refused() {
        let todos = Todos::default();
        let items: Vec<String> = (0..=MAX_ITEMS)
            .map(|index| item(&format!("task {index}"), "pending"))
            .collect();
        let list = format!(r#"{{"items":[{}]}}"#, items.join(","));
        assert!(todos.replace("s-1", &list).is_err());
        assert_eq!(todos.list("s-1").len(), 0);
    }

    #[test]
    fn a_blank_or_overlong_name_is_refused() {
        let todos = Todos::default();
        assert!(
            todos
                .replace("s-1", r#"{"items":[{"text":"  ","status":"pending"}]}"#)
                .is_err()
        );
        let long = "x".repeat(501);
        let list = format!(r#"{{"items":[{}]}}"#, item(&long, "pending"));
        assert!(todos.replace("s-1", &list).is_err());
        assert!(todos.replace("s-1", r#"{"items":[]}"#).is_ok());
    }

    #[test]
    fn a_name_is_trimmed() {
        let todos = Todos::default();
        let list = format!(r#"{{"items":[{}]}}"#, item("  Read the file  ", "pending"));
        todos.replace("s-1", &list).unwrap();
        assert_eq!(todos.list("s-1")[0].text, "Read the file");
    }

    #[test]
    fn the_list_survives_a_restart() {
        let directory = crate::test_dir::TestDir::new("bh-todos-test");
        let path = directory.to_path_buf();
        let first = Todos::new(path.clone());
        let list = format!(r#"{{"items":[{}]}}"#, item("One", "in_progress"));
        first.replace("s-1", &list).unwrap();
        let second = Todos::new(path.clone());
        assert_eq!(second.list("s-1").len(), 1);
        assert_eq!(second.list("s-1")[0].status, TodoStatus::InProgress);
        second.forget("s-1");
        let third = Todos::new(path.clone());
        assert_eq!(third.list("s-1").len(), 0);
    }

    #[test]
    fn an_unreadable_list_is_not_overwritten() {
        let directory = crate::test_dir::TestDir::new("bh-todos-corrupt");
        let path = directory.to_path_buf();
        std::fs::write(&path, b"{broken").unwrap();
        let todos = Todos::new(path.clone());
        assert!(todos.replace("s-1", r#"{"items":[]}"#).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{broken");
    }

    #[test]
    fn concurrent_updates_keep_both_sessions_on_disk() {
        let directory = crate::test_dir::TestDir::new("bh-todos-concurrent");
        let path = directory.to_path_buf();
        let todos = std::sync::Arc::new(Todos::new(path.clone()));
        std::thread::scope(|scope| {
            for session in ["s-1", "s-2"] {
                let todos = std::sync::Arc::clone(&todos);
                scope.spawn(move || {
                    for _ in 0..20 {
                        todos
                            .replace(
                                session,
                                r#"{"items":[{"text":"saved","status":"pending"}]}"#,
                            )
                            .unwrap();
                    }
                });
            }
        });
        let reopened = Todos::new(path.clone());
        assert_eq!(reopened.list("s-1").len(), 1);
        assert_eq!(reopened.list("s-2").len(), 1);
    }

    #[test]
    fn forgetting_a_session_drops_its_list() {
        let todos = Todos::default();
        let list = format!(r#"{{"items":[{}]}}"#, item("One", "pending"));
        todos.replace("s-1", &list).unwrap();
        todos.forget("s-1");
        assert_eq!(todos.list("s-1").len(), 0);
    }
}
