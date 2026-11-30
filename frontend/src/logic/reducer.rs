use std::collections::BTreeMap;

use bh_types::ipc::{
    CloseReason, CompletedBlock, ErrorEnvelope, RequestUsage, StreamFrame, ToolDecision,
    ToolPreview, UiEvent,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Text,
    Reasoning,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockBuffer {
    pub kind: BlockKind,
    pub text: String,
    pub done: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolState {
    Running,
    Ok,
    Denied,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolLine {
    pub call_id: String,
    pub name: String,
    pub preview: ToolPreview,
    pub state: ToolState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalCard {
    pub call_id: String,
    pub name: String,
    pub preview: ToolPreview,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnView {
    blocks: BTreeMap<u32, BlockBuffer>,
    tools: BTreeMap<String, ToolLine>,
    order: Vec<String>,
    approvals: Vec<ApprovalCard>,
    outcome: Option<CloseReason>,
    usage: Option<RequestUsage>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub reasoning_progressed: bool,
    pub reasoning_finished: bool,
    pub closed: bool,
}

impl TurnView {
    pub fn apply(&mut self, frame: StreamFrame) -> Applied {
        let mut applied = Applied::default();
        if self.outcome.is_some() {
            return applied;
        }
        match frame {
            StreamFrame::Batch { events } => {
                for event in events {
                    self.apply_event(event, &mut applied);
                }
            }
            StreamFrame::Usage(request) => self.usage = Some(request),
            StreamFrame::Closed { reason } => {
                self.outcome = Some(reason);
                applied.closed = true;
            }
            StreamFrame::Approval {
                call_id,
                name,
                preview,
            } => {
                if !self.approvals.iter().any(|card| card.call_id == call_id) {
                    self.approvals.push(ApprovalCard {
                        call_id,
                        name,
                        preview,
                    });
                }
            }
        }
        applied
    }

    pub fn fail(&mut self, error: ErrorEnvelope) -> bool {
        if self.outcome.is_some() {
            return false;
        }
        self.outcome = Some(CloseReason::Failed { error });
        true
    }

    pub fn outcome(&self) -> Option<&CloseReason> {
        self.outcome.as_ref()
    }

    pub fn usage(&self) -> Option<RequestUsage> {
        self.usage.clone()
    }

    pub fn answer_text(&self) -> String {
        self.joined(BlockKind::Text)
    }

    pub fn reasoning_text(&self) -> String {
        self.joined(BlockKind::Reasoning)
    }

    pub fn tools(&self) -> Vec<ToolLine> {
        self.order
            .iter()
            .filter_map(|call_id| self.tools.get(call_id))
            .cloned()
            .collect()
    }

    pub fn approvals(&self) -> Vec<ApprovalCard> {
        self.approvals.clone()
    }

    pub fn resolve(&mut self, call_id: &str, decision: ToolDecision) {
        self.approvals.retain(|card| card.call_id != call_id);
        if let Some(line) = self.tools.get_mut(call_id) {
            line.state = match decision {
                ToolDecision::Deny => ToolState::Denied,
                ToolDecision::Allow | ToolDecision::AllowSession => ToolState::Running,
            };
        }
    }

    fn joined(&self, kind: BlockKind) -> String {
        self.blocks
            .values()
            .filter(|block| block.kind == kind && !block.text.trim().is_empty())
            .map(|block| block.text.trim_end())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn note_tool(&mut self, call_id: &str, name: &str, preview: ToolPreview, state: ToolState) {
        if !self.tools.contains_key(call_id) {
            self.order.push(call_id.to_owned());
            self.tools.insert(
                call_id.to_owned(),
                ToolLine {
                    call_id: call_id.to_owned(),
                    name: name.to_owned(),
                    preview,
                    state,
                },
            );
        } else if let Some(line) = self.tools.get_mut(call_id) {
            if !name.is_empty() {
                name.clone_into(&mut line.name);
            }
            line.state = state;
            if preview != ToolPreview::default() {
                line.preview = preview;
            }
        }
    }

    fn apply_event(&mut self, event: UiEvent, applied: &mut Applied) {
        match event {
            UiEvent::TextDelta { index, text } => self.append(index, BlockKind::Text, &text),
            UiEvent::ReasoningDelta { index, text } => {
                applied.reasoning_progressed = true;
                self.append(index, BlockKind::Reasoning, &text);
            }
            UiEvent::BlockDone { index, block } => match block {
                CompletedBlock::Text { text } => {
                    self.insert_block(index, BlockKind::Text, text);
                }
                CompletedBlock::Reasoning { summary } => {
                    applied.reasoning_finished = true;
                    self.insert_block(index, BlockKind::Reasoning, summary);
                }
                CompletedBlock::ToolUse { call_id, name, .. } => {
                    self.note_tool(&call_id, &name, ToolPreview::default(), ToolState::Running);
                }
                CompletedBlock::ToolResult {
                    call_id,
                    name,
                    ok,
                    preview,
                } => {
                    let state = if ok { ToolState::Ok } else { ToolState::Failed };
                    self.note_tool(&call_id, &name, preview, state);
                }
            },
            UiEvent::ToolCall {
                call_id,
                name,
                preview,
                ..
            } => self.note_tool(&call_id, &name, preview, ToolState::Running),
            UiEvent::ToolResult {
                call_id,
                name,
                ok,
                preview,
            } => {
                let state = if ok { ToolState::Ok } else { ToolState::Failed };
                self.note_tool(&call_id, &name, preview, state);
            }
        }
    }

    fn insert_block(&mut self, index: u32, kind: BlockKind, text: String) {
        self.blocks.insert(
            index,
            BlockBuffer {
                kind,
                text,
                done: true,
            },
        );
    }

    fn append(&mut self, index: u32, kind: BlockKind, text: &str) {
        let block = self.blocks.entry(index).or_insert_with(|| BlockBuffer {
            kind,
            text: String::new(),
            done: false,
        });
        if !block.done && block.kind == kind {
            block.text.push_str(text);
        }
    }
}

#[cfg(test)]
mod tests {
    use bh_types::ipc::{StreamFrame, ToolDecision, ToolPreview, UiEvent};

    use super::{ToolState, TurnView};

    fn preview(title: &str) -> ToolPreview {
        ToolPreview {
            title: title.to_owned(),
            ..ToolPreview::default()
        }
    }

    #[test]
    fn an_approval_frame_adds_a_pending_card() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Approval {
            call_id: "c1".to_owned(),
            name: "write_file".to_owned(),
            preview: preview("Write a.txt"),
        });
        let cards = view.approvals();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].call_id, "c1");
    }

    #[test]
    fn a_denied_approval_marks_the_tool_line() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::ToolCall {
                index: 0,
                call_id: "c1".to_owned(),
                name: "write_file".to_owned(),
                preview: preview("Write a.txt"),
            }],
        });
        view.apply(StreamFrame::Approval {
            call_id: "c1".to_owned(),
            name: "write_file".to_owned(),
            preview: preview("Write a.txt"),
        });
        view.resolve("c1", ToolDecision::Deny);
        assert_eq!(view.approvals(), Vec::new());
        assert_eq!(view.tools()[0].state, ToolState::Denied);
    }

    #[test]
    fn a_tool_result_marks_the_line_done() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::ToolResult {
                call_id: "c1".to_owned(),
                name: "read_file".to_owned(),
                ok: true,
                preview: preview("Read a.txt"),
            }],
        });
        assert_eq!(view.tools()[0].state, ToolState::Ok);
    }
}
