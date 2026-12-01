use serde::{Deserialize, Serialize};

use crate::{ErrorCode, StopReason, Usage, UserAction};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestUsage {
    #[serde(default)]
    pub usage: Option<Usage>,
    #[serde(default)]
    pub context_window: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    pub user_action: Option<UserAction>,
    pub request_id: Option<String>,
    pub correlation_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamFrame {
    Batch {
        events: Vec<UiEvent>,
    },
    Closed {
        reason: CloseReason,
    },
    Approval {
        call_id: String,
        name: String,
        preview: ToolPreview,
    },
    Usage(RequestUsage),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPreview {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolDecision {
    Allow,
    AllowSession,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Attachment {
    Path {
        path: String,
    },
    Inline {
        name: String,
        media_type: String,
        data: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiEvent {
    Subagent {
        run_id: String,
        parent_call_id: String,
        role: String,
        frame: Box<StreamFrame>,
    },
    TextDelta {
        index: u32,
        text: String,
    },
    ReasoningDelta {
        index: u32,
        text: String,
    },
    BlockDone {
        index: u32,
        block: CompletedBlock,
    },
    ToolCall {
        index: u32,
        call_id: String,
        name: String,
        preview: ToolPreview,
    },
    ToolResult {
        call_id: String,
        name: String,
        ok: bool,
        preview: ToolPreview,
    },
    ToolOutput {
        call_id: String,
        stream: ToolStream,
        text: String,
    },
    ToolExit {
        call_id: String,
        code: Option<i32>,
        duration_ms: u64,
        truncated: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoItem {
    pub text: String,
    pub status: TodoStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStream {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CompletedBlock {
    Text {
        text: String,
    },
    Reasoning {
        summary: String,
    },
    ToolUse {
        call_id: String,
        name: String,
        input: String,
    },
    ToolResult {
        call_id: String,
        name: String,
        ok: bool,
        preview: ToolPreview,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CloseReason {
    Completed { stop_reason: StopReason },
    Cancelled,
    Failed { error: ErrorEnvelope },
}

#[cfg(test)]
mod tests {
    use super::{StreamFrame, ToolDecision, ToolPreview};

    #[test]
    fn the_wire_names_are_stable() {
        assert_eq!(
            serde_json::to_string(&ToolDecision::AllowSession).unwrap(),
            "\"allow_session\""
        );
        let frame = StreamFrame::Approval {
            call_id: "c1".to_owned(),
            name: "write_file".to_owned(),
            preview: ToolPreview::default(),
        };
        let json = serde_json::to_string(&frame).unwrap();
        assert!(json.contains("\"type\":\"approval\""));
        assert!(json.contains("\"call_id\":\"c1\""));
    }
}
