use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

use bh_types::ipc::{TodoItem, TodoStatus, ToolPreview, UiEvent};
use serde_json::{Value, json};

const OUTPUT_EVERY: Duration = Duration::from_millis(500);
const OUTPUT_KEPT: usize = 16 * 1024;

struct Output {
    text: String,
    shown: Instant,
}

pub struct View {
    root: PathBuf,
    turn: u64,
    outputs: HashMap<String, Output>,
}

impl View {
    pub fn new(root: PathBuf, turn: u64) -> Self {
        Self {
            root,
            turn,
            outputs: HashMap::new(),
        }
    }

    fn id(&self, call: &str) -> String {
        format!("{}:{call}", self.turn)
    }

    fn call(&self, id: &str, name: &str, preview: &ToolPreview, status: &str) -> Value {
        let title = if preview.title.trim().is_empty() {
            name.replace('_', " ")
        } else {
            preview.title.clone()
        };
        let mut call = json!({
            "toolCallId": self.id(id),
            "title": title,
            "kind": kind(name),
            "status": status,
            "content": described(preview)
        });
        if let Some(path) = &preview.path {
            call["locations"] = json!([{"path": self.root.join(path)}]);
        }
        call
    }

    pub fn pending(&self, id: &str, name: &str, preview: &ToolPreview) -> Value {
        self.call(id, name, preview, "pending")
    }

    pub fn translate(&mut self, event: UiEvent) -> Option<Value> {
        match event {
            UiEvent::TextDelta { text, .. } => Some(json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text}
            })),
            UiEvent::ReasoningDelta { text, .. } => Some(json!({
                "sessionUpdate": "agent_thought_chunk",
                "content": {"type": "text", "text": text}
            })),
            UiEvent::ToolCall {
                call_id,
                name,
                preview,
                ..
            } => {
                let mut call = self.call(&call_id, &name, &preview, "in_progress");
                call["sessionUpdate"] = json!("tool_call");
                Some(call)
            }
            UiEvent::ToolOutput { call_id, text, .. } => self.output(&call_id, &text),
            UiEvent::ToolResult {
                call_id,
                ok,
                preview,
                ..
            } => {
                let content = match self.outputs.remove(&call_id) {
                    Some(output) => shown(&output.text),
                    None => described(&preview),
                };
                Some(json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": self.id(&call_id),
                    "status": if ok { "completed" } else { "failed" },
                    "content": content
                }))
            }
            _ => None,
        }
    }

    fn output(&mut self, call: &str, text: &str) -> Option<Value> {
        let id = self.id(call);
        let output = self
            .outputs
            .entry(call.to_owned())
            .or_insert_with(|| Output {
                text: String::new(),
                shown: Instant::now(),
            });
        output.text.push_str(text);
        if output.text.len() > OUTPUT_KEPT * 2 {
            let mut from = output.text.len() - OUTPUT_KEPT;
            while !output.text.is_char_boundary(from) {
                from += 1;
            }
            output.text.drain(..from);
        }
        if output.shown.elapsed() < OUTPUT_EVERY {
            return None;
        }
        output.shown = Instant::now();
        Some(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": id,
            "content": shown(&output.text)
        }))
    }
}

pub fn plan(items: &[TodoItem]) -> Value {
    let entries: Vec<Value> = items
        .iter()
        .map(|item| {
            json!({
                "content": item.text,
                "priority": "medium",
                "status": match item.status {
                    TodoStatus::Pending => "pending",
                    TodoStatus::InProgress => "in_progress",
                    TodoStatus::Completed => "completed",
                }
            })
        })
        .collect();
    json!({"sessionUpdate": "plan", "entries": entries})
}

fn shown(text: &str) -> Value {
    json!([{"type": "content", "content": {"type": "text", "text": fenced("", text)}}])
}

fn fenced(language: &str, text: &str) -> String {
    let mut fence = "```".to_owned();
    while text.contains(&fence) {
        fence.push('`');
    }
    format!("{fence}{language}\n{}\n{fence}", text.trim_end())
}

fn described(preview: &ToolPreview) -> Value {
    let parts: Vec<Value> = [
        preview.command.as_ref().map(|text| fenced("", text)),
        preview.diff.as_ref().map(|text| fenced("diff", text)),
        preview.note.clone(),
    ]
    .into_iter()
    .flatten()
    .filter(|text| !text.trim().is_empty())
    .map(|text| json!({"type": "content", "content": {"type": "text", "text": text}}))
    .collect();
    json!(parts)
}

fn kind(name: &str) -> &'static str {
    match name {
        "edit_file" | "write_file" | "multi_edit" | "apply_patch" | "notebook_edit"
        | "ast_replace" | "edit_symbol" | "lsp_apply_edits" => "edit",
        "run_shell" | "execute" | "project_check" | "deps_update" | "benchmark_run"
        | "benchmark_profile" | "git_history_bisect" | "docker_run_in" | "remote_host_run" => {
            "execute"
        }
        "web_fetch" | "web_search" | "web_search_many" | "web_compare" => "fetch",
        "plan_ready" | "todo_write" => "think",
        "glob" | "grep" | "tree" | "list_dir" | "codebase_search" | "semantic_search"
        | "ast_search" | "repo_map" => "search",
        _ if name.starts_with("terminal_") || name.starts_with("test_") => "execute",
        _ if name.starts_with("file_change_") => "edit",
        _ if name.starts_with("web_inspect_") => "fetch",
        _ if bh_tools::is_read_only(name) => "read",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use bh_types::ipc::{ToolPreview, ToolStream, UiEvent};

    use super::{View, fenced};

    #[test]
    fn events_become_editor_updates() {
        let root = std::env::temp_dir();
        let mut view = View::new(root.clone(), 3);
        let text = view
            .translate(UiEvent::TextDelta {
                index: 0,
                text: "Hi".to_owned(),
            })
            .unwrap();
        assert_eq!(text["sessionUpdate"], "agent_message_chunk");
        assert_eq!(text["content"]["text"], "Hi");
        let call = view
            .translate(UiEvent::ToolCall {
                index: 0,
                call_id: "a".to_owned(),
                name: "edit_file".to_owned(),
                preview: ToolPreview {
                    title: "Edit a.rs".to_owned(),
                    path: Some("a.rs".to_owned()),
                    diff: Some("- a\n+ b".to_owned()),
                    ..ToolPreview::default()
                },
            })
            .unwrap();
        assert_eq!(call["toolCallId"], "3:a");
        assert_eq!(call["kind"], "edit");
        assert_eq!(call["status"], "in_progress");
        assert_eq!(
            call["locations"][0]["path"],
            root.join("a.rs").to_string_lossy().as_ref()
        );
        assert_eq!(
            call["content"][0]["content"]["text"],
            "```diff\n- a\n+ b\n```"
        );
        for _ in 0..2 {
            let quiet = view.translate(UiEvent::ToolOutput {
                call_id: "a".to_owned(),
                stream: ToolStream::Stdout,
                text: "line\n".to_owned(),
            });
            assert!(quiet.is_none());
        }
        let done = view
            .translate(UiEvent::ToolResult {
                call_id: "a".to_owned(),
                name: "edit_file".to_owned(),
                ok: false,
                preview: ToolPreview::default(),
            })
            .unwrap();
        assert_eq!(done["status"], "failed");
        assert_eq!(
            done["content"][0]["content"]["text"],
            "```\nline\nline\n```"
        );
        assert!(view.translate(UiEvent::Thinking).is_none());
    }

    #[test]
    fn a_fence_inside_the_text_does_not_end_the_block() {
        assert_eq!(fenced("", "```\nx\n```"), "````\n```\nx\n```\n````");
    }
}
