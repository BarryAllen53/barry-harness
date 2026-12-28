mod ask;
pub mod http;
pub mod manager;
pub mod oauth;
pub mod stdio;
pub mod wire;

pub use ask::{Asker, Question};
pub use manager::{
    Manager, PromptArgument, PromptInfo, PromptMessage, ResourceContent, ResourceInfo,
    ServerStatus, SyncReport, TOOL_PREFIX,
};

pub const SYNC_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);
pub const COLD_SYNC_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct Events {
    queue: std::sync::Mutex<std::collections::VecDeque<serde_json::Value>>,
    tools_changed: std::sync::atomic::AtomicBool,
}

impl Events {
    fn capture(&self, message: &serde_json::Value) {
        if message.get("id").is_some()
            || !message["method"]
                .as_str()
                .is_some_and(|s| s.starts_with("notifications/") && s.len() < 256)
        {
            return;
        }
        if message["method"] == "notifications/tools/list_changed" {
            self.mark_tools_changed();
        }
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if queue.len() == 64 {
            queue.pop_front();
        }
        let event = if message.to_string().len() > 8192 {
            serde_json::json!({"method":message["method"],"truncated":true})
        } else {
            message.clone()
        };
        queue.push_back(event);
    }
    fn mark_tools_changed(&self) {
        self.tools_changed
            .store(true, std::sync::atomic::Ordering::Release);
    }
    fn take_tools_changed(&self) -> bool {
        self.tools_changed
            .swap(false, std::sync::atomic::Ordering::AcqRel)
    }
    fn recent(&self, limit: usize) -> Vec<serde_json::Value> {
        let queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queue
            .iter()
            .skip(queue.len().saturating_sub(limit))
            .cloned()
            .collect()
    }
}

#[test]
fn event_history_is_bounded_and_excludes_requests() {
    use serde_json::json;
    let events = Events::default();
    for n in 0..80 {
        events.capture(&json!({"method":"notifications/progress","params":n}));
    }
    events.capture(&json!({"method":"notifications/progress","id":1}));
    assert_eq!(events.recent(100).len(), 64);
    assert_eq!(events.recent(1)[0]["params"], 79);
    events.capture(&json!({"method":"notifications/message","params":"X".repeat(9000)}));
    assert_eq!(events.recent(1)[0]["truncated"], true);
}
