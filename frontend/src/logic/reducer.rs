use std::collections::{BTreeMap, BTreeSet};

use bh_types::ipc::{
    CloseReason, CompletedBlock, ErrorEnvelope, QuestionPrompt, RequestUsage, StreamFrame,
    ToolDecision, ToolPreview, ToolStream, UiEvent,
};

use crate::logic::{
    pictures::{self, Picture},
    usage::Throughput,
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
    pub started_ms: Option<u64>,
    pub ended_ms: Option<u64>,
}

impl BlockBuffer {
    pub fn elapsed_ms(&self) -> Option<u64> {
        match (self.started_ms, self.ended_ms) {
            (Some(started), Some(ended)) => Some(ended.saturating_sub(started)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReasoningBlock {
    pub text: String,
    pub elapsed_ms: Option<u64>,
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
    Reasoning(u64),
    Text(u64),
    Tool(String),
}

#[derive(Clone, Copy, Debug)]
pub enum SpokenStep<'a> {
    Reasoning(u64, &'a BlockBuffer),
    Tool(&'a ToolLine),
}

fn step_rank(step: &Step) -> u8 {
    match step {
        Step::Reasoning(_) => 0,
        Step::Text(_) => 1,
        Step::Tool(_) => 2,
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
    pub pictures: Vec<Picture>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolExit {
    pub code: Option<i32>,
    pub duration_ms: u64,
    pub truncated: bool,
}

fn changed_path(line: &ToolLine) -> Option<String> {
    if line.state != ToolState::Ok
        || !matches!(
            line.name.as_str(),
            "write_file" | "edit_file" | "multi_edit"
        )
    {
        return None;
    }
    line.preview.path.clone().or_else(|| {
        let input: serde_json::Value = serde_json::from_str(line.preview.diff.as_deref()?).ok()?;
        input["path"].as_str().map(str::to_owned)
    })
}

const OUTPUT_CAP: usize = 60 * 1024;
const SUBAGENT_TASK_CHARS: usize = 300;
const CHARS_PER_TOKEN: u64 = 4;
const MIN_THROUGHPUT_WINDOW_MS: u64 = 250;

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
    pub parts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionCard {
    pub call_id: String,
    pub questions: Vec<QuestionPrompt>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentView {
    pub run_id: String,
    pub parent_call_id: String,
    pub role: String,
    pub provider: String,
    pub model: String,
    pub task: String,
    pub files: BTreeSet<String>,
    pub view: Box<TurnView>,
}

impl SubagentView {
    pub fn running(&self) -> bool {
        self.view.outcome().is_none()
    }

    fn note_files(&mut self, events: &[UiEvent]) {
        for event in events {
            if let UiEvent::ToolResult {
                name,
                ok: true,
                preview: ToolPreview {
                    path: Some(path), ..
                },
                ..
            } = event
                && matches!(name.as_str(), "write_file" | "edit_file" | "multi_edit")
            {
                self.files.insert(path.clone());
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnView {
    switched: Option<String>,
    activity: Option<String>,
    blocks: BTreeMap<u64, BlockBuffer>,
    tools: BTreeMap<String, ToolLine>,
    order: Vec<String>,
    next_seq: u64,
    open: BTreeMap<(BlockKind, u32), u64>,
    approvals: Vec<ApprovalCard>,
    questions: Vec<QuestionCard>,
    outcome: Option<CloseReason>,
    usage: Option<RequestUsage>,
    subagents: BTreeMap<String, SubagentView>,
    request_chars: u64,
    settled_tokens: u64,
    decode_ms: u64,
    first_ms: Option<u64>,
    last_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub closed: bool,
}

impl TurnView {
    pub fn apply(&mut self, frame: StreamFrame) -> Applied {
        self.apply_at(frame, None)
    }

    pub fn apply_at(&mut self, frame: StreamFrame, now_ms: Option<u64>) -> Applied {
        let mut applied = Applied::default();
        if self.outcome.is_some() {
            return applied;
        }
        match frame {
            StreamFrame::Batch { events } => {
                for event in events {
                    self.apply_event(event, now_ms);
                }
            }
            StreamFrame::Usage(request) => {
                if let Some(usage) = &request.usage {
                    self.settle_request(usage.output_tokens, now_ms);
                }
                if request.usage.is_none()
                    && let Some(known) = &mut self.usage
                {
                    known.context = request.context;
                } else {
                    self.usage = Some(request);
                }
            }
            StreamFrame::Closed { reason } => {
                self.close(reason);
                applied.closed = true;
            }
            StreamFrame::Approval {
                call_id,
                name,
                preview,
                parts,
            } => {
                if !self.approvals.iter().any(|card| card.call_id == call_id) {
                    self.approvals.push(ApprovalCard {
                        call_id,
                        name,
                        preview,
                        parts,
                    });
                }
            }
            StreamFrame::MessageRead { .. } => {}
            StreamFrame::Question { call_id, questions } => {
                if !self.questions.iter().any(|card| card.call_id == call_id) {
                    self.questions.push(QuestionCard { call_id, questions });
                }
            }
        }
        applied
    }

    pub fn hand_over(&mut self) -> Self {
        let mut next = Self {
            usage: self.usage.clone(),
            request_chars: self.request_chars,
            settled_tokens: self.settled_tokens,
            decode_ms: self.decode_ms,
            first_ms: self.first_ms,
            last_ms: self.last_ms,
            next_seq: self.next_seq,
            ..Self::default()
        };
        let running: Vec<String> = self
            .subagents
            .iter()
            .filter(|(_, child)| child.running())
            .map(|(id, _)| id.clone())
            .collect();
        for id in running {
            if let Some(child) = self.subagents.remove(&id) {
                next.subagents.insert(id, child);
            }
        }
        let moved: Vec<String> = self
            .order
            .iter()
            .filter(|key| {
                self.tools.get(*key).is_some_and(|line| {
                    line.state == ToolState::Running
                        || next
                            .subagents
                            .values()
                            .any(|child| child.parent_call_id == line.call_id)
                })
            })
            .cloned()
            .collect();
        for key in moved {
            self.order.retain(|kept| *kept != key);
            if let Some(line) = self.tools.remove(&key) {
                next.tools.insert(key.clone(), line);
                next.order.push(key);
            }
        }
        next.approvals = std::mem::take(&mut self.approvals);
        next.questions = std::mem::take(&mut self.questions);
        self.close(CloseReason::Completed {
            stop_reason: bh_types::StopReason::EndTurn,
        });
        next
    }

    pub fn fail(&mut self, error: ErrorEnvelope) -> bool {
        if self.outcome.is_some() {
            return false;
        }
        self.close(CloseReason::Failed { error });
        true
    }

    fn close(&mut self, reason: CloseReason) {
        self.questions.clear();
        self.approvals.clear();
        for line in self.tools.values_mut() {
            if line.state == ToolState::Running {
                line.state = ToolState::Failed;
            }
        }
        for child in self.subagents.values_mut() {
            if child.view.outcome.is_none() {
                child.view.close(CloseReason::Cancelled);
            }
        }
        self.outcome = Some(reason);
    }

    pub fn has_steps(&self) -> bool {
        !self.tools.is_empty()
            || self
                .blocks
                .values()
                .any(|block| !block.text.trim().is_empty())
    }

    pub fn switched(&self) -> Option<&str> {
        self.switched.as_deref()
    }

    pub fn waiting_label(&self) -> Option<&str> {
        if self.outcome.is_some()
            || self.has_steps()
            || !self.approvals.is_empty()
            || !self.questions.is_empty()
            || !self.subagents.is_empty()
        {
            return None;
        }
        Some(self.activity.as_deref().unwrap_or("Generating"))
    }

    pub fn outcome(&self) -> Option<&CloseReason> {
        self.outcome.as_ref()
    }

    pub fn usage(&self) -> Option<RequestUsage> {
        self.usage.clone()
    }

    pub fn throughput(&self) -> Option<Throughput> {
        let tokens = self
            .settled_tokens
            .saturating_add(self.request_chars.div_ceil(CHARS_PER_TOKEN));
        if tokens == 0 {
            return None;
        }
        let live_span = match (self.first_ms, self.last_ms) {
            (Some(first), Some(last)) if last > first => last - first,
            _ => 0,
        };
        let elapsed_ms = self
            .decode_ms
            .saturating_add(live_span)
            .max(MIN_THROUGHPUT_WINDOW_MS);
        Some(Throughput {
            tokens,
            elapsed_ms,
            live: self.outcome.is_none(),
        })
    }

    pub fn answer_text(&self) -> String {
        self.blocks
            .values()
            .filter(|block| block.kind == BlockKind::Text && !block.text.trim().is_empty())
            .map(|block| block.text.trim_end())
            .collect::<Vec<_>>()
            .join("\n\n")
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

    pub fn unplaced_approvals(&self) -> Vec<ApprovalCard> {
        self.approvals
            .iter()
            .filter(|card| !self.tools.values().any(|line| line.call_id == card.call_id))
            .cloned()
            .collect()
    }

    pub fn questions(&self) -> Vec<QuestionCard> {
        self.questions.clone()
    }

    pub fn resolve_question(&mut self, call_id: &str) {
        for child in self.subagents.values_mut() {
            child.view.resolve_question(call_id);
        }
        self.questions.retain(|card| card.call_id != call_id);
    }

    pub fn subagents(&self, parent_call_id: &str) -> Vec<SubagentView> {
        self.subagents
            .values()
            .filter(|child| child.parent_call_id == parent_call_id)
            .cloned()
            .collect()
    }

    pub fn all_subagents(&self) -> impl Iterator<Item = &SubagentView> {
        self.subagents.values()
    }

    fn subagent_entry(
        &mut self,
        run_id: String,
        parent_call_id: &str,
        role: &str,
    ) -> Option<&mut SubagentView> {
        if run_id.len() > 128
            || parent_call_id.len() > 256
            || !matches!(
                role,
                "researcher" | "architect" | "implementer" | "reviewer" | "tester"
            )
        {
            return None;
        }
        let child = self
            .subagents
            .entry(run_id.clone())
            .or_insert_with(|| SubagentView {
                run_id,
                parent_call_id: parent_call_id.to_owned(),
                role: role.to_owned(),
                provider: String::new(),
                model: String::new(),
                task: String::new(),
                files: BTreeSet::new(),
                view: Box::default(),
            });
        (child.parent_call_id == parent_call_id && child.role == role).then_some(child)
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
            if line.call_id == call_id && line.state == ToolState::Running {
                line.state = state;
            }
        }
    }

    pub fn steps(&self) -> Vec<Step> {
        let mut steps: Vec<(u64, Step)> = Vec::new();
        for (seq, block) in &self.blocks {
            if block.text.trim().is_empty() {
                continue;
            }
            match block.kind {
                BlockKind::Text => steps.push((*seq, Step::Text(*seq))),
                BlockKind::Reasoning => steps.push((*seq, Step::Reasoning(*seq))),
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

    pub fn split_steps(&self, finished: bool) -> (Vec<Step>, Vec<Step>) {
        let mut work = self.steps();
        let answer = work
            .iter()
            .rposition(|step| !matches!(step, Step::Text(_)))
            .map_or(0, |index| index + 1);
        let mut answer = work.split_off(answer);
        if finished
            && answer.is_empty()
            && let Some(index) = work.iter().rposition(|step| matches!(step, Step::Text(_)))
        {
            answer.push(work.remove(index));
        }
        (work, answer)
    }

    pub fn changed_files(&self) -> usize {
        let own = self.tools.values().filter_map(changed_path);
        let children = self
            .subagents
            .values()
            .flat_map(|child| child.files.iter().cloned());
        own.chain(children).collect::<BTreeSet<_>>().len()
    }

    pub fn media(&self) -> Vec<bh_types::ipc::MediaPlayback> {
        self.order
            .iter()
            .filter_map(|key| self.tools.get(key)?.preview.media.clone())
            .collect()
    }

    pub fn made_pictures(&self) -> Vec<Picture> {
        self.order
            .iter()
            .filter_map(|key| self.tools.get(key))
            .filter(|line| line.name == "generate_image")
            .flat_map(|line| line.pictures.clone())
            .collect()
    }

    pub fn needs_reply(&self) -> bool {
        !self.approvals.is_empty()
            || !self.questions.is_empty()
            || self
                .subagents
                .values()
                .any(|child| child.view.needs_reply())
    }

    pub fn text_at(&self, index: u64) -> Option<String> {
        self.blocks
            .get(&index)
            .filter(|block| block.kind == BlockKind::Text)
            .map(|block| block.text.trim().to_owned())
    }

    pub fn reasoning_at(&self, index: u64) -> Option<ReasoningBlock> {
        self.blocks
            .get(&index)
            .filter(|block| block.kind == BlockKind::Reasoning)
            .map(|block| ReasoningBlock {
                text: block.text.trim().to_owned(),
                elapsed_ms: block.elapsed_ms(),
                done: block.done,
            })
    }

    pub fn tool_count(&self) -> usize {
        self.tools.len()
    }

    pub fn tool_ref(&self, key: &str) -> Option<&ToolLine> {
        self.tools.get(key)
    }

    pub fn approval_cards(&self) -> &[ApprovalCard] {
        &self.approvals
    }

    pub fn question_cards(&self) -> &[QuestionCard] {
        &self.questions
    }

    pub fn spoken_steps(&self) -> impl Iterator<Item = SpokenStep<'_>> {
        let mut reasoning = self
            .blocks
            .iter()
            .filter(|(_, block)| {
                block.kind == BlockKind::Reasoning && !block.text.trim().is_empty()
            })
            .map(|(seq, block)| (*seq, SpokenStep::Reasoning(*seq, block)))
            .peekable();
        let mut tools = self
            .order
            .iter()
            .filter_map(|key| self.tools.get(key))
            .map(|line| (line.seq, SpokenStep::Tool(line)))
            .peekable();
        std::iter::from_fn(move || {
            let reasoning_first = match (reasoning.peek(), tools.peek()) {
                (Some((reasoning_seq, _)), Some((tool_seq, _))) => reasoning_seq < tool_seq,
                (Some(_), None) => true,
                (None, _) => false,
            };
            let next = if reasoning_first {
                reasoning.next()
            } else {
                tools.next()
            };
            next.map(|(_, step)| step)
        })
    }

    fn take_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.saturating_add(1);
        self.next_seq
    }

    fn note_output(&mut self, chars: usize, now_ms: Option<u64>) {
        if chars == 0 {
            return;
        }
        self.request_chars = self
            .request_chars
            .saturating_add(u64::try_from(chars).unwrap_or(u64::MAX));
        if let Some(now) = now_ms {
            self.first_ms.get_or_insert(now);
            self.last_ms = Some(now);
        }
    }

    fn settle_request(&mut self, reported_tokens: u64, now_ms: Option<u64>) {
        let tokens = if reported_tokens > 0 {
            reported_tokens
        } else {
            self.request_chars.div_ceil(CHARS_PER_TOKEN)
        };
        if let (Some(first), Some(end)) = (self.first_ms, now_ms.or(self.last_ms))
            && end > first
        {
            self.decode_ms = self.decode_ms.saturating_add(end - first);
        }
        self.settled_tokens = self.settled_tokens.saturating_add(tokens);
        self.request_chars = 0;
        self.first_ms = None;
        self.last_ms = None;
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
                pictures: Vec::new(),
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
                    if preview.media.is_some() {
                        line.preview.media.clone_from(&preview.media);
                    }
                }
                if state == ToolState::Ok {
                    line.pictures = pictures::of_tool(&line.name, preview);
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
                pictures: pictures::of_tool(name, preview),
            },
        );
    }
    #[allow(clippy::too_many_lines)]
    fn apply_event(&mut self, event: UiEvent, now_ms: Option<u64>) {
        match event {
            UiEvent::DesktopRequest { .. } => {}
            UiEvent::Compacting { active } => {
                self.activity = active.then(|| "Compacting context".to_owned());
            }
            UiEvent::PowerShellStarted { .. } => {
                self.activity = Some("Running PowerShell".to_owned());
            }
            UiEvent::Thinking => self.activity = Some("Thinking".to_owned()),
            UiEvent::ModelSwitched { model, reason } => {
                self.switched = Some(format!("Answered by {model}, because {reason}."));
            }
            UiEvent::PreparingTool { name } => self.activity = Some(format!("Preparing {name}")),
            UiEvent::Subagent {
                run_id,
                parent_call_id,
                role,
                frame,
            } => {
                if matches!(frame.as_ref(), StreamFrame::Batch { events } if events.iter().any(|event| matches!(event, UiEvent::Subagent { .. } | UiEvent::SubagentStarted { .. })))
                {
                    return;
                }
                let Some(child) = self.subagent_entry(run_id, &parent_call_id, &role) else {
                    return;
                };
                if let StreamFrame::Batch { events } = frame.as_ref() {
                    child.note_files(events);
                }
                if child.view.apply_at(*frame, now_ms).closed {
                    child.view.approvals.clear();
                }
            }
            UiEvent::SubagentStarted {
                run_id,
                parent_call_id,
                role,
                provider,
                model,
                task,
            } => {
                if provider.len() > 128 || model.len() > 256 {
                    return;
                }
                if let Some(child) = self.subagent_entry(run_id, &parent_call_id, &role) {
                    child.provider = provider;
                    child.model = model;
                    child.task = task.chars().take(SUBAGENT_TASK_CHARS).collect();
                }
            }
            UiEvent::TextDelta { index, text } => {
                self.note_output(text.chars().count(), now_ms);
                self.append(index, BlockKind::Text, &text, now_ms);
            }
            UiEvent::ReasoningDelta { index, text } => {
                self.note_output(text.chars().count(), now_ms);
                self.append(index, BlockKind::Reasoning, &text, now_ms);
            }
            UiEvent::BlockDone { index, block } => match block {
                CompletedBlock::Text { text } => {
                    self.insert_block(index, BlockKind::Text, text, now_ms);
                }
                CompletedBlock::Reasoning { summary } => {
                    self.insert_block(index, BlockKind::Reasoning, summary, now_ms);
                }
                CompletedBlock::ToolUse {
                    call_id,
                    name,
                    input,
                } => {
                    self.note_output(input.chars().count(), now_ms);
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
                let asked = format!("{call_id}:ask-");
                self.questions
                    .retain(|card| card.call_id != call_id && !card.call_id.starts_with(&asked));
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

    fn insert_block(&mut self, index: u32, kind: BlockKind, mut text: String, now_ms: Option<u64>) {
        let seq = self
            .open
            .remove(&(kind, index))
            .unwrap_or_else(|| self.take_seq());
        let started_ms = self
            .blocks
            .get(&seq)
            .and_then(|existing| existing.started_ms);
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
                started_ms,
                ended_ms: now_ms,
            },
        );
    }

    fn append(&mut self, index: u32, kind: BlockKind, text: &str, now_ms: Option<u64>) {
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
            started_ms: now_ms,
            ended_ms: None,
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
    fn a_switched_model_is_named_with_its_reason() {
        let mut view = TurnView::default();
        assert_eq!(view.switched(), None);
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::ModelSwitched {
                model: "openai/small".to_owned(),
                reason: "this is a simple question".to_owned(),
            }],
        });
        assert_eq!(
            view.switched(),
            Some("Answered by openai/small, because this is a simple question.")
        );
    }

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
        assert_eq!(
            view.reasoning_at(1).expect("a reasoning block").text,
            "thinking"
        );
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
            totals: None,
            cache: None,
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
                totals: None,
                cache: None,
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
            parts: Vec::new(),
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
            parts: Vec::new(),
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

    fn started(run_id: &str, role: &str, task: &str) -> StreamFrame {
        StreamFrame::Batch {
            events: vec![UiEvent::SubagentStarted {
                run_id: run_id.to_owned(),
                parent_call_id: "delegate-1".to_owned(),
                role: role.to_owned(),
                provider: "anthropic".to_owned(),
                model: "claude-opus".to_owned(),
                task: task.to_owned(),
            }],
        }
    }

    fn child_result(name: &str, ok: bool, path: Option<&str>) -> StreamFrame {
        child_frame(StreamFrame::Batch {
            events: vec![UiEvent::ToolResult {
                call_id: format!("child-1:{name}"),
                name: name.to_owned(),
                ok,
                preview: ToolPreview {
                    title: name.to_owned(),
                    path: path.map(str::to_owned),
                    ..ToolPreview::default()
                },
            }],
        })
    }

    #[test]
    fn a_started_event_records_provider_model_and_a_bounded_task() {
        let mut view = TurnView::default();
        view.apply(started("child-1", "implementer", &"é".repeat(500)));
        let child = view.subagent("child-1").unwrap();
        assert_eq!(child.provider, "anthropic");
        assert_eq!(child.model, "claude-opus");
        assert_eq!(child.task.chars().count(), 300);
        assert!(child.running());
        assert_eq!(view.subagents("delegate-1").len(), 1);
    }

    #[test]
    fn a_started_event_with_an_unknown_role_is_ignored() {
        let mut view = TurnView::default();
        view.apply(started("child-0", "orchestrator", "x"));
        assert!(view.subagent("child-0").is_none());
        for index in 0..70 {
            view.apply(started(&format!("run-{index}"), "tester", "x"));
        }
        assert_eq!(view.subagents("delegate-1").len(), 70);
        assert!(view.subagent("run-69").is_some());
    }

    #[test]
    fn child_frames_keep_the_started_details_and_collect_distinct_written_files() {
        let mut view = TurnView::default();
        view.apply(started("child-1", "implementer", "Fix it"));
        view.apply(child_result("write_file", true, Some("src/a.rs")));
        view.apply(child_result("edit_file", true, Some("src/a.rs")));
        view.apply(child_result("multi_edit", true, Some("src/b.rs")));
        view.apply(child_result("write_file", false, Some("src/failed.rs")));
        view.apply(child_result("read_file", true, Some("src/read.rs")));
        view.apply(child_result("edit_file", true, None));
        let child = view.subagent("child-1").unwrap();
        assert_eq!(child.task, "Fix it");
        assert_eq!(
            child.files.iter().map(String::as_str).collect::<Vec<_>>(),
            ["src/a.rs", "src/b.rs"]
        );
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
            parts: Vec::new(),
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
            parts: Vec::new(),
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
        assert_eq!(view.waiting_label(), None);
        view.resolve("c1", ToolDecision::Allow);
        assert_eq!(view.tools()[0].state, ToolState::Ok);
        view.apply(StreamFrame::Closed {
            reason: bh_types::ipc::CloseReason::Cancelled,
        });
        assert_ne!(view.tools()[1].state, ToolState::Running);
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
    fn a_read_message_hands_running_work_over_to_the_next_reply() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![
                UiEvent::BlockDone {
                    index: 0,
                    block: super::CompletedBlock::Text {
                        text: "first answer".to_owned(),
                    },
                },
                UiEvent::ToolCall {
                    index: 1,
                    call_id: "c1".to_owned(),
                    name: "write_file".to_owned(),
                    preview: preview("Write a.txt"),
                },
            ],
        });
        view.apply(StreamFrame::Approval {
            call_id: "c1".to_owned(),
            name: "write_file".to_owned(),
            preview: preview("Write a.txt"),
            parts: Vec::new(),
        });
        let mut next = view.hand_over();
        assert!(view.outcome().is_some());
        assert_eq!(view.tools(), Vec::new());
        assert_eq!(view.approvals(), Vec::new());
        assert!(next.outcome().is_none());
        assert_eq!(next.approvals().len(), 1);
        next.apply(StreamFrame::Batch {
            events: vec![UiEvent::ToolResult {
                call_id: "c1".to_owned(),
                name: "write_file".to_owned(),
                ok: true,
                preview: preview("Write a.txt"),
            }],
        });
        assert_eq!(next.tools().len(), 1);
        assert_eq!(next.tools()[0].state, ToolState::Ok);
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

    fn thought(index: u32, text: &str) -> UiEvent {
        UiEvent::BlockDone {
            index,
            block: super::CompletedBlock::Reasoning {
                summary: text.to_owned(),
            },
        }
    }

    fn reasoning_delta(index: u32, text: &str) -> UiEvent {
        UiEvent::ReasoningDelta {
            index,
            text: text.to_owned(),
        }
    }

    #[test]
    fn reasoning_steps_interleave_with_text_and_tools_in_block_order() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![
                thought(0, "Look at the file first."),
                UiEvent::BlockDone {
                    index: 1,
                    block: super::CompletedBlock::Text {
                        text: "Reading it.".to_owned(),
                    },
                },
                UiEvent::ToolCall {
                    index: 2,
                    call_id: "a".to_owned(),
                    name: "read_file".to_owned(),
                    preview: preview("Read a.txt"),
                },
                thought(0, "Now plan the edit."),
                UiEvent::ToolCall {
                    index: 1,
                    call_id: "b".to_owned(),
                    name: "edit_file".to_owned(),
                    preview: preview("Edit a.txt"),
                },
            ],
        });
        assert_eq!(
            view.steps(),
            vec![
                super::Step::Reasoning(1),
                super::Step::Text(2),
                super::Step::Tool("3".to_owned()),
                super::Step::Reasoning(4),
                super::Step::Tool("5".to_owned()),
            ]
        );
    }

    #[test]
    fn waiting_indicator_ends_on_visible_activity() {
        let mut view = TurnView::default();
        view.apply(usage_frame(0));
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::Compacting { active: true }],
        });
        assert_eq!(view.waiting_label(), Some("Compacting context"));
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::Compacting { active: false }],
        });
        view.apply(text_batch("  "));
        assert_eq!(view.waiting_label(), Some("Generating"));
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::Thinking],
        });
        assert_eq!(view.waiting_label(), Some("Thinking"));
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::PreparingTool {
                name: "edit_file".into(),
            }],
        });
        assert_eq!(view.waiting_label(), Some("Preparing edit_file"));
        assert_eq!(view.tool_count(), 0);
        view.apply(text_batch("Hello"));
        assert_eq!(view.waiting_label(), None);
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![reasoning_delta(0, "Checking")],
        });
        assert_eq!(view.waiting_label(), None);
        let mut view = TurnView::default();
        view.apply(StreamFrame::Approval {
            call_id: "c".into(),
            name: "edit_file".into(),
            preview: preview("Edit"),
            parts: Vec::new(),
        });
        assert_eq!(view.waiting_label(), None);
        view.apply(StreamFrame::Closed {
            reason: bh_types::ipc::CloseReason::Cancelled,
        });
        assert_eq!(view.approvals, Vec::new());
        assert_eq!(view.waiting_label(), None);
    }

    #[test]
    fn blank_reasoning_is_not_a_step() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![thought(0, "  \n")],
        });
        assert_eq!(view.steps(), Vec::new());
    }

    #[test]
    fn each_reasoning_block_times_only_its_own_thinking() {
        let mut view = TurnView::default();
        view.apply_at(
            StreamFrame::Batch {
                events: vec![reasoning_delta(0, "First "), reasoning_delta(0, "thought.")],
            },
            Some(1_000),
        );
        view.apply_at(
            StreamFrame::Batch {
                events: vec![thought(0, "")],
            },
            Some(4_000),
        );
        view.apply_at(
            StreamFrame::Batch {
                events: vec![UiEvent::ToolCall {
                    index: 1,
                    call_id: "a".to_owned(),
                    name: "run_shell".to_owned(),
                    preview: preview("Run the build"),
                }],
            },
            Some(5_000),
        );
        view.apply_at(
            StreamFrame::Batch {
                events: vec![reasoning_delta(0, "Second thought.")],
            },
            Some(125_000),
        );
        let streaming = view.reasoning_at(3).expect("the second block");
        assert_eq!(streaming.elapsed_ms, None);
        assert!(!streaming.done);
        view.apply_at(
            StreamFrame::Batch {
                events: vec![thought(0, "")],
            },
            Some(127_500),
        );
        let first = view.reasoning_at(1).expect("the first block");
        let second = view.reasoning_at(3).expect("the second block");
        assert_eq!(first.text, "First thought.");
        assert_eq!(first.elapsed_ms, Some(3_000));
        assert_eq!(second.text, "Second thought.");
        assert_eq!(second.elapsed_ms, Some(2_500));
        assert!(second.done);
    }

    #[test]
    fn a_block_without_deltas_has_no_duration() {
        let mut view = TurnView::default();
        view.apply_at(
            StreamFrame::Batch {
                events: vec![thought(0, "Done at once.")],
            },
            Some(9_000),
        );
        assert_eq!(view.reasoning_at(1).expect("a block").elapsed_ms, None);
    }

    fn text_batch(text: &str) -> StreamFrame {
        StreamFrame::Batch {
            events: vec![UiEvent::TextDelta {
                index: 0,
                text: text.to_owned(),
            }],
        }
    }

    fn usage_frame(output_tokens: u64) -> StreamFrame {
        StreamFrame::Usage(bh_types::ipc::RequestUsage {
            totals: None,
            cache: None,
            usage: Some(bh_types::Usage {
                output_tokens,
                ..bh_types::Usage::default()
            }),
            context: None,
        })
    }

    #[test]
    fn a_context_only_frame_keeps_the_usage_that_was_already_known() {
        let mut view = TurnView::default();
        view.apply(usage_frame(10));
        view.apply(StreamFrame::Usage(bh_types::ipc::RequestUsage {
            totals: None,
            cache: None,
            usage: None,
            context: Some(bh_types::ipc::ContextLimit {
                tokens: Some(500),
                source: bh_types::ipc::LimitSource::Assumed,
            }),
        }));
        let usage = view.usage().expect("the meter is kept");
        assert_eq!(usage.usage.map(|usage| usage.output_tokens), Some(10));
        assert_eq!(usage.context.and_then(|context| context.tokens), Some(500));
    }

    #[test]
    fn throughput_reports_a_live_rate_and_the_turn_average_after_close() {
        let mut view = TurnView::default();
        view.apply_at(text_batch("abcdefghijkl"), Some(1_000));
        view.apply_at(text_batch("mnop"), Some(2_000));
        let live = view.throughput().expect("a live rate");
        assert!(live.live);
        assert_eq!(live.tokens, 4);
        assert_eq!(live.elapsed_ms, 1_000);
        assert_eq!(live.label(), "4.0 tok/s");
        view.apply_at(
            StreamFrame::Closed {
                reason: bh_types::ipc::CloseReason::Cancelled,
            },
            Some(9_000),
        );
        let finished = view.throughput().expect("a finished rate");
        assert!(!finished.live);
        assert_eq!(finished.elapsed_ms, 1_000);
        assert_eq!(finished.label(), "avg 4.0 tok/s");
    }

    #[test]
    fn a_long_tool_pause_between_streams_does_not_dilute_the_rate() {
        let mut view = TurnView::default();
        view.apply_at(text_batch(&"a".repeat(400)), Some(1_000));
        view.apply_at(text_batch(&"a".repeat(400)), Some(2_000));
        view.apply_at(usage_frame(200), Some(2_100));
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::ToolResult {
                call_id: "call-1".to_owned(),
                name: "read_file".to_owned(),
                ok: true,
                preview: ToolPreview::default(),
            }],
        });
        view.apply_at(text_batch(&"a".repeat(400)), Some(60_000));
        view.apply_at(text_batch(&"a".repeat(400)), Some(61_000));
        view.apply_at(usage_frame(200), Some(61_100));
        let throughput = view.throughput().expect("a rate");
        assert_eq!(throughput.tokens, 400);
        assert_eq!(throughput.elapsed_ms, 2_200);
        assert_eq!(throughput.label(), "182 tok/s");
    }

    #[test]
    fn a_long_pause_between_deltas_stays_in_the_decode_span() {
        let mut view = TurnView::default();
        view.apply_at(text_batch("abcd"), Some(1_000));
        view.apply_at(text_batch("efgh"), Some(1_500));
        view.apply_at(text_batch("ijkl"), Some(30_000));
        view.apply_at(text_batch("mnop"), Some(30_500));
        let throughput = view.throughput().expect("a rate");
        assert_eq!(throughput.tokens, 4);
        assert_eq!(throughput.elapsed_ms, 29_500);
    }

    #[test]
    fn reported_tokens_replace_the_estimate_for_their_request_only() {
        let mut view = TurnView::default();
        view.apply_at(text_batch(&"a".repeat(40)), Some(1_000));
        view.apply_at(text_batch(&"a".repeat(40)), Some(2_000));
        view.apply_at(usage_frame(50), Some(2_100));
        view.apply_at(text_batch(&"a".repeat(40)), Some(3_000));
        view.apply_at(text_batch(&"a".repeat(40)), Some(4_000));
        let throughput = view.throughput().expect("a rate");
        assert_eq!(throughput.tokens, 70);
        assert_eq!(throughput.elapsed_ms, 2_100);
    }

    #[test]
    fn a_request_without_reported_tokens_keeps_its_estimate() {
        let mut view = TurnView::default();
        view.apply_at(text_batch(&"a".repeat(40)), Some(1_000));
        view.apply_at(text_batch(&"a".repeat(40)), Some(2_000));
        view.apply_at(usage_frame(0), Some(2_100));
        let throughput = view.throughput().expect("a rate");
        assert_eq!(throughput.tokens, 20);
        assert_eq!(throughput.elapsed_ms, 1_100);
    }

    #[test]
    fn reported_output_tokens_fill_in_when_no_text_deltas_arrive() {
        let mut view = TurnView::default();
        view.apply_at(usage_frame(100), Some(1_000));
        let throughput = view.throughput().expect("a reported rate");
        assert_eq!(throughput.tokens, 100);
        assert!(throughput.live);
    }

    #[test]
    fn a_question_frame_adds_a_card_that_resolves_once() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Question {
            call_id: "question-1".to_owned(),
            questions: vec![bh_types::ipc::QuestionPrompt {
                question: "Which file?".to_owned(),
                header: "File".to_owned(),
                options: vec![bh_types::ipc::QuestionOption {
                    label: "main.rs".to_owned(),
                    description: "The entry point.".to_owned(),
                }],
                multiple: None,
            }],
        });
        assert_eq!(view.questions().len(), 1);
        assert_eq!(view.questions()[0].call_id, "question-1");
        view.resolve_question("question-1");
        assert_eq!(view.questions(), Vec::new());
    }

    #[test]
    fn a_finished_tool_takes_its_open_questions_away() {
        let mut view = TurnView::default();
        for call_id in ["c1:ask-1", "c1", "c10:ask-1"] {
            view.apply(StreamFrame::Question {
                call_id: call_id.to_owned(),
                questions: Vec::new(),
            });
        }
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::ToolResult {
                call_id: "c1".to_owned(),
                name: "mcp__server__ask".to_owned(),
                ok: true,
                preview: preview("Ask"),
            }],
        });
        let left: Vec<String> = view
            .questions()
            .into_iter()
            .map(|card| card.call_id)
            .collect();
        assert_eq!(left, ["c10:ask-1"]);
    }

    #[test]
    fn spoken_steps_borrow_reasoning_and_tools_in_step_order() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![
                UiEvent::ReasoningDelta {
                    index: 0,
                    text: "first thought".to_owned(),
                },
                UiEvent::TextDelta {
                    index: 1,
                    text: "an answer".to_owned(),
                },
                UiEvent::ToolCall {
                    index: 2,
                    call_id: "c1".to_owned(),
                    name: "read_file".to_owned(),
                    preview: preview("Read a.txt"),
                },
                UiEvent::ReasoningDelta {
                    index: 3,
                    text: "second thought".to_owned(),
                },
                UiEvent::ToolCall {
                    index: 4,
                    call_id: "c2".to_owned(),
                    name: "run_shell".to_owned(),
                    preview: preview("Run"),
                },
            ],
        });
        let borrowed: Vec<String> = view
            .spoken_steps()
            .map(|step| match step {
                super::SpokenStep::Reasoning(seq, _) => format!("reasoning-{seq}"),
                super::SpokenStep::Tool(line) => format!("tool-{}", line.seq),
            })
            .collect();
        let owned: Vec<String> = view
            .steps()
            .into_iter()
            .filter_map(|step| match step {
                super::Step::Reasoning(seq) => Some(format!("reasoning-{seq}")),
                super::Step::Tool(key) => Some(format!("tool-{key}")),
                super::Step::Text(_) => None,
            })
            .collect();
        assert_eq!(borrowed, owned);
        assert_eq!(borrowed.len(), 4);
    }

    #[test]
    fn spoken_steps_skip_blank_reasoning() {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::ReasoningDelta {
                index: 0,
                text: "  \n".to_owned(),
            }],
        });
        assert_eq!(view.spoken_steps().count(), 0);
    }
}
