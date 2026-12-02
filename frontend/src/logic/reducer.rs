use std::collections::BTreeMap;

use bh_types::ipc::{
    CloseReason, CompletedBlock, ErrorEnvelope, RequestUsage, StreamFrame, ToolDecision,
    ToolPreview, ToolStream, UiEvent,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
pub enum Step {
    Text(u64),
    Tool(String),
}

fn step_rank(step: &Step) -> u8 {
    match step {
        Step::Text(_) => 0,
        Step::Tool(_) => 1,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolLine {
    pub index: u32,
    pub seq: u64,
    pub call_id: String,
    pub name: String,
    pub preview: ToolPreview,
    pub state: ToolState,
    pub stdout: String,
    pub stderr: String,
    pub exit: Option<ToolExit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolExit {
    pub code: Option<i32>,
    pub duration_ms: u64,
    pub truncated: bool,
}

const OUTPUT_CAP: usize = 60 * 1024;

fn append_bounded(target: &mut String, text: &str) {
    target.push_str(text);
    if target.len() <= OUTPUT_CAP {
        return;
    }
    let mut cut = target.len() - OUTPUT_CAP;
    while cut < target.len() && !target.is_char_boundary(cut) {
        cut += 1;
    }
    target.drain(..cut);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalCard {
    pub call_id: String,
    pub name: String,
    pub preview: ToolPreview,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentView {
    pub run_id: String,
    pub parent_call_id: String,
    pub role: String,
    pub view: Box<TurnView>,
}

impl SubagentView {
    pub fn running(&self) -> bool {
        self.view.outcome().is_none()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnView {
    blocks: BTreeMap<u64, BlockBuffer>,
    tools: BTreeMap<String, ToolLine>,
    order: Vec<String>,
    next_seq: u64,
    open: BTreeMap<(BlockKind, u32), u64>,
    approvals: Vec<ApprovalCard>,
    outcome: Option<CloseReason>,
    usage: Option<RequestUsage>,
    subagents: BTreeMap<String, SubagentView>,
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

    pub fn subagents(&self, parent_call_id: &str) -> Vec<SubagentView> {
        self.subagents
            .values()
            .filter(|child| child.parent_call_id == parent_call_id)
            .cloned()
            .collect()
    }

    pub fn subagent(&self, run_id: &str) -> Option<SubagentView> {
        self.subagents.get(run_id).cloned()
    }

    pub fn resolve(&mut self, call_id: &str, decision: ToolDecision) {
        for child in self.subagents.values_mut() {
            child.view.resolve(call_id, decision);
        }
        self.approvals.retain(|card| card.call_id != call_id);
        let state = match decision {
            ToolDecision::Deny => ToolState::Denied,
            ToolDecision::Allow | ToolDecision::AllowSession => ToolState::Running,
        };
        for line in self.tools.values_mut() {
            if line.call_id == call_id {
                line.state = state;
            }
        }
    }

    pub fn steps(&self) -> Vec<Step> {
        let mut steps: Vec<(u64, Step)> = Vec::new();
        for (seq, block) in &self.blocks {
            if block.kind == BlockKind::Text && !block.text.trim().is_empty() {
                steps.push((*seq, Step::Text(*seq)));
            }
        }
        for key in &self.order {
            if let Some(line) = self.tools.get(key) {
                steps.push((line.seq, Step::Tool(key.clone())));
            }
        }
        steps.sort_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then_with(|| step_rank(&left.1).cmp(&step_rank(&right.1)))
        });
        steps.into_iter().map(|(_, step)| step).collect()
    }

    pub fn text_at(&self, index: u64) -> Option<String> {
        self.blocks
            .get(&index)
            .filter(|block| block.kind == BlockKind::Text)
            .map(|block| block.text.trim().to_owned())
    }

    pub fn tool_at(&self, key: &str) -> Option<ToolLine> {
        self.tools.get(key).cloned()
    }

    fn joined(&self, kind: BlockKind) -> String {
        self.blocks
            .values()
            .filter(|block| block.kind == kind && !block.text.trim().is_empty())
            .map(|block| block.text.trim_end())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn take_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.saturating_add(1);
        self.next_seq
    }

    fn running_line(&self, index: u32, call_id: &str) -> Option<String> {
        self.order
            .iter()
            .rev()
            .find(|key| {
                self.tools.get(*key).is_some_and(|line| {
                    line.index == index
                        && line.call_id == call_id
                        && line.state == ToolState::Running
                })
            })
            .cloned()
    }

    fn note_tool_start(&mut self, index: u32, call_id: &str, name: &str) {
        if self.running_line(index, call_id).is_some() {
            return;
        }
        let seq = self.take_seq();
        let key = seq.to_string();
        self.order.push(key.clone());
        self.tools.insert(
            key,
            ToolLine {
                index,
                seq,
                call_id: call_id.to_owned(),
                name: name.to_owned(),
                preview: ToolPreview::default(),
                state: ToolState::Running,
                stdout: String::new(),
                stderr: String::new(),
                exit: None,
            },
        );
    }

    fn set_tool_preview(&mut self, index: u32, call_id: &str, preview: &ToolPreview) {
        let Some(key) = self.running_line(index, call_id) else {
            return;
        };
        let Some(line) = self.tools.get_mut(&key) else {
            return;
        };
        if *preview != ToolPreview::default() {
            line.preview = preview.clone();
        }
    }

    fn note_tool_result(
        &mut self,
        call_id: &str,
        name: &str,
        preview: &ToolPreview,
        state: ToolState,
    ) {
        let running = self
            .order
            .iter()
            .rev()
            .find(|key| {
                self.tools
                    .get(*key)
                    .is_some_and(|line| line.call_id == call_id && line.state == ToolState::Running)
            })
            .cloned();
        let any = running.or_else(|| {
            self.order
                .iter()
                .rev()
                .find(|key| {
                    self.tools
                        .get(*key)
                        .is_some_and(|line| line.call_id == call_id)
                })
                .cloned()
        });
        if let Some(key) = any {
            if let Some(line) = self.tools.get_mut(&key) {
                if !name.is_empty() {
                    name.clone_into(&mut line.name);
                }
                line.state = state;
                if *preview != ToolPreview::default() {
                    if !preview.title.is_empty() && preview.title != "Tool result" {
                        line.preview.title.clone_from(&preview.title);
                    }
                    if preview.path.is_some() {
                        line.preview.path.clone_from(&preview.path);
                    }
                    if preview.command.is_some() {
                        line.preview.command.clone_from(&preview.command);
                    }
                    if preview.diff.is_some() {
                        line.preview.diff.clone_from(&preview.diff);
                    }
                    if preview.note.is_some() {
                        line.preview.note.clone_from(&preview.note);
                    }
                }
            }
            return;
        }
        let seq = self.take_seq();
        let key = seq.to_string();
        self.order.push(key.clone());
        self.tools.insert(
            key,
            ToolLine {
                index: 0,
                seq,
                call_id: call_id.to_owned(),
                name: name.to_owned(),
                preview: preview.clone(),
                state,
                stdout: String::new(),
                stderr: String::new(),
                exit: None,
            },
        );
    }
    #[allow(clippy::too_many_lines)]
    fn apply_event(&mut self, event: UiEvent, applied: &mut Applied) {
        match event {
            UiEvent::Subagent {
                run_id,
                parent_call_id,
                role,
                frame,
            } => {
                if run_id.len() > 128
                    || parent_call_id.len() > 256
                    || !matches!(
                        role.as_str(),
                        "researcher" | "architect" | "implementer" | "reviewer" | "tester"
                    )
                    || (!self.subagents.contains_key(&run_id) && self.subagents.len() >= 6)
                    || matches!(frame.as_ref(), StreamFrame::Batch { events } if events.iter().any(|event| matches!(event, UiEvent::Subagent { .. })))
                {
                    return;
                }
                let child = self
                    .subagents
                    .entry(run_id.clone())
                    .or_insert_with(|| SubagentView {
                        run_id,
                        parent_call_id: parent_call_id.clone(),
                        role: role.clone(),
                        view: Box::default(),
                    });
                if child.parent_call_id == parent_call_id
                    && child.role == role
                    && child.view.apply(*frame).closed
                {
                    child.view.approvals.clear();
                }
            }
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
                CompletedBlock::ToolUse {
                    call_id,
                    name,
                    input,
                } => {
                    self.note_tool_start(index, &call_id, &name);
                    self.set_tool_preview(
                        index,
                        &call_id,
                        &ToolPreview {
                            title: name,
                            diff: Some(input),
                            ..ToolPreview::default()
                        },
                    );
                }
                CompletedBlock::ToolResult {
                    call_id,
                    name,
                    ok,
                    preview,
                } => {
                    let state = if ok { ToolState::Ok } else { ToolState::Failed };
                    self.note_tool_result(&call_id, &name, &preview, state);
                }
            },
            UiEvent::ToolCall {
                index,
                call_id,
                name,
                preview,
            } => {
                self.note_tool_start(index, &call_id, &name);
                self.set_tool_preview(index, &call_id, &preview);
            }
            UiEvent::ToolResult {
                call_id,
                name,
                ok,
                preview,
            } => {
                let state = if ok { ToolState::Ok } else { ToolState::Failed };
                self.note_tool_result(&call_id, &name, &preview, state);
            }
            UiEvent::ToolOutput {
                call_id,
                stream,
                text,
            } => {
                for line in self.tools.values_mut() {
                    if line.call_id != call_id {
                        continue;
                    }
                    match stream {
                        ToolStream::Stdout => append_bounded(&mut line.stdout, &text),
                        ToolStream::Stderr => append_bounded(&mut line.stderr, &text),
                    }
                }
            }
            UiEvent::ToolExit {
                call_id,
                code,
                duration_ms,
                truncated,
            } => {
                for line in self.tools.values_mut() {
                    if line.call_id != call_id {
                        continue;
                    }
                    line.exit = Some(ToolExit {
                        code,
                        duration_ms,
                        truncated,
                    });
                }
            }
        }
    }

    fn insert_block(&mut self, index: u32, kind: BlockKind, mut text: String) {
        let seq = self
            .open
            .remove(&(kind, index))
            .unwrap_or_else(|| self.take_seq());
        if text.is_empty()
            && let Some(existing) = self.blocks.get(&seq)
        {
            text.clone_from(&existing.text);
        }
        self.blocks.insert(
            seq,
            BlockBuffer {
                kind,
                text,
                done: true,
            },
        );
    }

    fn append(&mut self, index: u32, kind: BlockKind, text: &str) {
        let seq = if let Some(seq) = self.open.get(&(kind, index)).copied() {
            seq
        } else {
            let seq = self.take_seq();
            self.open.insert((kind, index), seq);
            seq
        };
        let block = self.blocks.entry(seq).or_insert_with(|| BlockBuffer {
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

    use super::{ApprovalCard, SubagentView, ToolLine, ToolState, TurnView};

    #[test]
    fn empty_reasoning_completion_keeps_streamed_content() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![
                UiEvent::ReasoningDelta {
                    index: 0,
                    text: "thinking".to_owned(),
                },
                UiEvent::BlockDone {
                    index: 0,
                    block: bh_types::ipc::CompletedBlock::Reasoning {
                        summary: String::new(),
                    },
                },
            ],
        });
        assert_eq!(view.reasoning_text(), "thinking");
    }

    fn child_frame(frame: StreamFrame) -> StreamFrame {
        StreamFrame::Batch {
            events: vec![UiEvent::Subagent {
                run_id: "child-1".to_owned(),
                parent_call_id: "delegate-1".to_owned(),
                role: "implementer".to_owned(),
                frame: Box::new(frame),
            }],
        }
    }

    #[test]
    fn child_events_do_not_update_parent_tools_or_context_usage() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Usage(bh_types::ipc::RequestUsage {
            usage: Some(bh_types::Usage {
                input_tokens: 10,
                ..bh_types::Usage::default()
            }),
            context: Some(bh_types::ipc::ContextLimit {
                tokens: Some(1000),
                source: bh_types::ipc::LimitSource::BuiltIn,
            }),
        }));
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::ToolCall {
                index: 0,
                call_id: "call-1".to_owned(),
                name: "read_file".to_owned(),
                preview: preview("Parent read"),
            }],
        });
        view.apply(child_frame(StreamFrame::Batch {
            events: vec![UiEvent::ToolCall {
                index: 0,
                call_id: "call-1".to_owned(),
                name: "write_file".to_owned(),
                preview: preview("Child write"),
            }],
        }));
        view.apply(child_frame(StreamFrame::Usage(
            bh_types::ipc::RequestUsage {
                usage: Some(bh_types::Usage {
                    input_tokens: 500,
                    ..bh_types::Usage::default()
                }),
                context: Some(bh_types::ipc::ContextLimit {
                    tokens: Some(2000),
                    source: bh_types::ipc::LimitSource::BuiltIn,
                }),
            },
        )));
        assert_eq!(view.tools()[0].name, "read_file");
        assert_eq!(view.usage().unwrap().usage.unwrap().input_tokens, 10);
        let children = view.subagents("delegate-1");
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].view.tools()[0].name, "write_file");
        assert_eq!(
            children[0]
                .view
                .usage()
                .unwrap()
                .usage
                .unwrap()
                .input_tokens,
            500
        );
    }

    #[test]
    fn namespaced_child_approval_resolves_inside_its_activity() {
        let mut view = TurnView::default();
        view.apply(child_frame(StreamFrame::Approval {
            call_id: "child-1:call-1".to_owned(),
            name: "write_file".to_owned(),
            preview: preview("Child write"),
        }));
        assert_eq!(view.approvals(), Vec::<ApprovalCard>::new());
        assert_eq!(view.subagents("delegate-1")[0].view.approvals().len(), 1);
        view.resolve("child-1:call-1", ToolDecision::Deny);
        assert_eq!(
            view.subagents("delegate-1")[0].view.approvals(),
            Vec::<ApprovalCard>::new()
        );
    }

    #[test]
    fn a_closed_child_drops_its_pending_approvals() {
        let mut view = TurnView::default();
        view.apply(child_frame(StreamFrame::Approval {
            call_id: "child-1:call-1".to_owned(),
            name: "write_file".to_owned(),
            preview: preview("Child write"),
        }));
        assert_eq!(view.subagent("child-1").unwrap().view.approvals().len(), 1);
        view.apply(child_frame(StreamFrame::Closed {
            reason: bh_types::ipc::CloseReason::Cancelled,
        }));
        assert_eq!(
            view.subagent("child-1").unwrap().view.approvals(),
            Vec::<ApprovalCard>::new()
        );
        assert!(!view.subagent("child-1").unwrap().running());
    }

    #[test]
    fn child_progress_and_failure_stay_inside_the_child_view() {
        let mut view = TurnView::default();
        view.apply(child_frame(StreamFrame::Batch {
            events: vec![UiEvent::ToolCall {
                index: 0,
                call_id: "child-1:call-1".to_owned(),
                name: "run_shell".to_owned(),
                preview: preview("cargo test"),
            }],
        }));
        assert_eq!(
            view.subagent("child-1").unwrap().view.tools()[0].state,
            ToolState::Running
        );
        view.apply(child_frame(StreamFrame::Batch {
            events: vec![UiEvent::ToolResult {
                call_id: "child-1:call-1".to_owned(),
                name: "run_shell".to_owned(),
                ok: true,
                preview: preview("cargo test"),
            }],
        }));
        assert_eq!(
            view.subagent("child-1").unwrap().view.tools()[0].state,
            ToolState::Ok
        );
        assert_eq!(view.tools(), Vec::<ToolLine>::new());
        assert_eq!(view.outcome(), None);
        assert!(view.subagent("child-1").unwrap().running());
        view.apply(child_frame(StreamFrame::Closed {
            reason: bh_types::ipc::CloseReason::Failed {
                error: bh_types::ipc::ErrorEnvelope {
                    code: bh_types::ErrorCode::NetworkUnreachable,
                    message: "the child could not reach its provider".to_owned(),
                    retryable: true,
                    user_action: None,
                    request_id: None,
                    correlation_id: "child-1".to_owned(),
                },
            },
        }));
        assert!(matches!(
            view.subagent("child-1").unwrap().view.outcome(),
            Some(bh_types::ipc::CloseReason::Failed { .. })
        ));
        assert!(!view.subagent("child-1").unwrap().running());
        assert_eq!(view.outcome(), None);
    }

    #[test]
    fn an_unknown_role_or_a_nested_child_is_ignored() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::Subagent {
                run_id: "child-1".to_owned(),
                parent_call_id: "delegate-1".to_owned(),
                role: "orchestrator".to_owned(),
                frame: Box::new(StreamFrame::Batch { events: Vec::new() }),
            }],
        });
        assert_eq!(view.subagents("delegate-1").len(), 0);
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::Subagent {
                run_id: "child-1".to_owned(),
                parent_call_id: "delegate-1".to_owned(),
                role: "reviewer".to_owned(),
                frame: Box::new(child_frame(StreamFrame::Batch { events: Vec::new() })),
            }],
        });
        assert!(view.subagent("child-1").is_none());
    }

    #[test]
    fn a_frame_without_child_activity_still_reaches_the_parent_view() {
        let mut view = TurnView::default();
        view.apply(serde_json::from_str::<StreamFrame>(r#"{"type":"batch","events":[{"type":"text_delta","index":0,"text":"older record"}]}"#).unwrap());
        assert!(view.answer_text().contains("older record"));
        assert_eq!(view.subagents("delegate-1"), Vec::<SubagentView>::new());
    }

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
    fn text_and_tool_steps_follow_their_block_order() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![
                UiEvent::BlockDone {
                    index: 1,
                    block: super::CompletedBlock::Text {
                        text: "Reading the file.".to_owned(),
                    },
                },
                UiEvent::ToolCall {
                    index: 2,
                    call_id: "a".to_owned(),
                    name: "read_file".to_owned(),
                    preview: preview("Read a.txt"),
                },
                UiEvent::BlockDone {
                    index: 3,
                    block: super::CompletedBlock::Text {
                        text: "Here it is.".to_owned(),
                    },
                },
                UiEvent::ToolCall {
                    index: 4,
                    call_id: "b".to_owned(),
                    name: "list_dir".to_owned(),
                    preview: preview("List the folder"),
                },
            ],
        });
        assert_eq!(
            view.steps(),
            vec![
                super::Step::Text(1),
                super::Step::Tool("2".to_owned()),
                super::Step::Text(3),
                super::Step::Tool("4".to_owned()),
            ]
        );
    }

    #[test]
    fn a_call_id_reused_in_a_later_step_keeps_both_lines() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![
                UiEvent::ToolCall {
                    index: 1,
                    call_id: "c1".to_owned(),
                    name: "read_file".to_owned(),
                    preview: preview("Read a.txt"),
                },
                UiEvent::ToolResult {
                    call_id: "c1".to_owned(),
                    name: "read_file".to_owned(),
                    ok: true,
                    preview: preview("Read a.txt"),
                },
                UiEvent::ToolCall {
                    index: 3,
                    call_id: "c1".to_owned(),
                    name: "list_dir".to_owned(),
                    preview: preview("List the folder"),
                },
            ],
        });
        let lines = view.tools();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].index, 1);
        assert_eq!(lines[0].state, ToolState::Ok);
        assert_eq!(lines[1].index, 3);
        assert_eq!(lines[1].name, "list_dir");
        assert_eq!(lines[1].state, ToolState::Running);
    }

    #[test]
    fn a_second_iteration_keeps_its_text_below_the_first_ones_tools() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![
                UiEvent::BlockDone {
                    index: 0,
                    block: super::CompletedBlock::Text {
                        text: "I will edit the file.".to_owned(),
                    },
                },
                UiEvent::ToolCall {
                    index: 1,
                    call_id: "c1".to_owned(),
                    name: "edit_file".to_owned(),
                    preview: preview("Edit a.txt"),
                },
                UiEvent::ToolResult {
                    call_id: "c1".to_owned(),
                    name: "edit_file".to_owned(),
                    ok: false,
                    preview: preview("Edit a.txt"),
                },
            ],
        });
        view.apply(StreamFrame::Batch {
            events: vec![
                UiEvent::BlockDone {
                    index: 0,
                    block: super::CompletedBlock::Text {
                        text: "The file is edited.".to_owned(),
                    },
                },
                UiEvent::ToolCall {
                    index: 1,
                    call_id: "c1".to_owned(),
                    name: "read_file".to_owned(),
                    preview: preview("Read a.txt"),
                },
            ],
        });
        let steps = view.steps();
        assert_eq!(steps.len(), 4, "{steps:?}");
        assert_eq!(steps[0], super::Step::Text(1));
        assert_eq!(steps[1], super::Step::Tool("2".to_owned()));
        assert_eq!(steps[2], super::Step::Text(3));
        assert_eq!(steps[3], super::Step::Tool("4".to_owned()));
        assert_eq!(
            view.text_at(1).as_deref(),
            Some("I will edit the file."),
            "the first iteration text survives"
        );
        assert_eq!(view.text_at(3).as_deref(), Some("The file is edited."));
    }

    #[test]
    fn a_failed_result_shows_the_line_as_failed() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![
                UiEvent::ToolCall {
                    index: 2,
                    call_id: "c9".to_owned(),
                    name: "run_shell".to_owned(),
                    preview: preview("Run a command"),
                },
                UiEvent::ToolResult {
                    call_id: "c9".to_owned(),
                    name: "run_shell".to_owned(),
                    ok: false,
                    preview: preview("Run a command"),
                },
            ],
        });
        assert_eq!(view.tools()[0].state, ToolState::Failed);
    }
}
