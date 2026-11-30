#![allow(clippy::needless_pass_by_value)]

use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
};

use bh_types::ipc::{TodoItem, TodoStatus};
use serde::Deserialize;
use tauri::State;

use crate::commands::AppState;

pub const MAX_ITEMS: usize = 100;
pub const MAX_TEXT: usize = 500;

#[derive(Default)]
pub struct Todos {
    lists: Mutex<BTreeMap<String, Vec<TodoItem>>>,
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
    pub fn replace(&self, session: &str, arguments: &str) -> Result<Vec<TodoItem>, String> {
        let incoming: Incoming = serde_json::from_str(arguments)
            .map_err(|_| "the task list is not the expected JSON object".to_owned())?;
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
        self.lists
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session.to_owned(), items.clone());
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

    pub fn forget(&self, session: &str) {
        self.lists
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session);
    }
}

#[tauri::command]
pub fn todos_list(state: State<'_, AppState>, session: String) -> Vec<TodoItem> {
    state.todos().list(&session)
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
    fn forgetting_a_session_drops_its_list() {
        let todos = Todos::default();
        let list = format!(r#"{{"items":[{}]}}"#, item("One", "pending"));
        todos.replace("s-1", &list).unwrap();
        todos.forget("s-1");
        assert_eq!(todos.list("s-1").len(), 0);
    }
}
