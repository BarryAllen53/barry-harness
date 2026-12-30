use std::collections::{BTreeMap, BTreeSet};

use crate::logic::{
    reducer::{SpokenStep, ToolLine, ToolState, TurnView},
    transcript::reasoning_label,
};

#[derive(Debug, Default)]
pub struct Spoken {
    reasoning_started: BTreeSet<u64>,
    reasoning_finished: BTreeSet<u64>,
    tools: BTreeMap<u64, ToolState>,
    approvals: BTreeSet<String>,
    questions: BTreeSet<String>,
}

impl Spoken {
    pub fn observe(&mut self, view: &TurnView) -> Vec<String> {
        let mut words = Vec::new();
        for step in view.spoken_steps() {
            match step {
                SpokenStep::Reasoning(index, block) => {
                    if !block.done && self.reasoning_started.insert(index) {
                        words.push("Thinking".to_owned());
                    }
                    if block.done && self.reasoning_finished.insert(index) {
                        self.reasoning_started.insert(index);
                        words.push(match block.elapsed_ms() {
                            Some(elapsed) => reasoning_label(Some(elapsed)),
                            None => "Finished thinking".to_owned(),
                        });
                    }
                }
                SpokenStep::Tool(line) => {
                    let previous = self.tools.insert(line.seq, line.state);
                    if previous != Some(line.state) {
                        if previous.is_none() && line.state == ToolState::Running {
                            words.push(tool_start(line));
                        } else if let Some(text) = tool_finish(line, line.state) {
                            words.push(text);
                        }
                    }
                }
            }
        }
        for card in view.approval_cards() {
            if !self.approvals.contains(&card.call_id) {
                self.approvals.insert(card.call_id.clone());
                words.push(if card.name == "run_shell" {
                    "Approval needed to run a command".to_owned()
                } else {
                    format!("Approval needed for {}", card.name)
                });
            }
        }
        for card in view.question_cards() {
            if !self.questions.contains(&card.call_id) {
                self.questions.insert(card.call_id.clone());
                words.push("The assistant is asking a question".to_owned());
            }
        }
        words
    }
}

fn tool_start(line: &ToolLine) -> String {
    match line.name.as_str() {
        "run_shell" => "Running command".to_owned(),
        "read_file" | "list_dir" | "glob" | "grep" | "project_check" => {
            "Reading project files".to_owned()
        }
        "write_file" | "edit_file" | "multi_edit" => "Editing a file".to_owned(),
        name if name.starts_with("file_change_") => "Editing a file".to_owned(),
        name if [
            "code_scan_",
            "code_measure_",
            "project_audit_",
            "file_scan_",
            "file_peek_",
        ]
        .iter()
        .any(|group| name.starts_with(group)) =>
        {
            "Reading project files".to_owned()
        }
        name if name.starts_with("web_inspect_") => "Checking a web page".to_owned(),
        name if name.starts_with("package_info_") => "Looking up a package".to_owned(),
        name if name.starts_with("git_") => "Running a Git command".to_owned(),
        name if name.starts_with("gh_") => "Running a GitHub command".to_owned(),
        _ => "Running a tool".to_owned(),
    }
}

fn tool_finish(line: &ToolLine, state: ToolState) -> Option<String> {
    let command = line.name == "run_shell";
    match state {
        ToolState::Running => None,
        ToolState::Ok => Some(if command {
            "Command finished".to_owned()
        } else {
            "Tool finished".to_owned()
        }),
        ToolState::Failed => Some(if command {
            "Command failed".to_owned()
        } else {
            "Tool failed".to_owned()
        }),
        ToolState::Denied => Some("Tool denied".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use bh_types::ipc::{CompletedBlock, StreamFrame, ToolPreview, ToolStream, UiEvent};

    use super::Spoken;
    use crate::logic::reducer::TurnView;

    #[test]
    fn reasoning_announces_its_start_and_its_duration_once() {
        let mut view = TurnView::default();
        let mut spoken = Spoken::default();
        view.apply_at(
            StreamFrame::Batch {
                events: vec![UiEvent::ReasoningDelta {
                    index: 0,
                    text: "weigh the options".to_owned(),
                }],
            },
            Some(1_000),
        );
        assert_eq!(spoken.observe(&view), ["Thinking"]);
        assert_eq!(spoken.observe(&view), Vec::<String>::new());
        view.apply_at(
            StreamFrame::Batch {
                events: vec![UiEvent::BlockDone {
                    index: 0,
                    block: CompletedBlock::Reasoning {
                        summary: String::new(),
                    },
                }],
            },
            Some(3_000),
        );
        assert_eq!(spoken.observe(&view), ["Reasoned for 2 seconds"]);
        assert_eq!(spoken.observe(&view), Vec::<String>::new());
    }

    #[test]
    fn a_command_announces_start_and_finish_once() {
        let mut view = TurnView::default();
        let mut spoken = Spoken::default();
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::ToolCall {
                index: 1,
                call_id: "call-1".to_owned(),
                name: "run_shell".to_owned(),
                preview: ToolPreview {
                    command: Some("cargo test".to_owned()),
                    ..ToolPreview::default()
                },
            }],
        });
        assert_eq!(spoken.observe(&view), ["Running command"]);
        assert_eq!(spoken.observe(&view), Vec::<String>::new());
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::ToolResult {
                call_id: "call-1".to_owned(),
                name: "run_shell".to_owned(),
                ok: true,
                preview: ToolPreview::default(),
            }],
        });
        assert_eq!(spoken.observe(&view), ["Command finished"]);
        assert_eq!(spoken.observe(&view), Vec::<String>::new());
    }

    #[test]
    fn a_failed_command_is_announced_as_failed() {
        let mut view = TurnView::default();
        let mut spoken = Spoken::default();
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::ToolResult {
                call_id: "call-2".to_owned(),
                name: "run_shell".to_owned(),
                ok: false,
                preview: ToolPreview::default(),
            }],
        });
        assert_eq!(spoken.observe(&view), ["Command failed"]);
    }

    #[test]
    fn an_approval_request_is_announced_once() {
        let mut view = TurnView::default();
        let mut spoken = Spoken::default();
        view.apply(StreamFrame::Approval {
            call_id: "call-3".to_owned(),
            name: "run_shell".to_owned(),
            preview: ToolPreview::default(),
            parts: Vec::new(),
        });
        assert_eq!(spoken.observe(&view), ["Approval needed to run a command"]);
        assert_eq!(spoken.observe(&view), Vec::<String>::new());
    }

    #[test]
    fn output_and_text_frames_after_a_tool_start_say_nothing() {
        let mut view = TurnView::default();
        let mut spoken = Spoken::default();
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::ToolCall {
                index: 1,
                call_id: "call-4".to_owned(),
                name: "run_shell".to_owned(),
                preview: ToolPreview::default(),
            }],
        });
        assert_eq!(spoken.observe(&view), ["Running command"]);
        for round in 0..50 {
            view.apply(StreamFrame::Batch {
                events: vec![
                    UiEvent::ToolOutput {
                        call_id: "call-4".to_owned(),
                        stream: ToolStream::Stdout,
                        text: format!(
                            "line {round}
"
                        ),
                    },
                    UiEvent::TextDelta {
                        index: 2,
                        text: "working".to_owned(),
                    },
                ],
            });
            assert_eq!(spoken.observe(&view), Vec::<String>::new());
        }
        view.apply(StreamFrame::Batch {
            events: vec![UiEvent::ToolResult {
                call_id: "call-4".to_owned(),
                name: "run_shell".to_owned(),
                ok: true,
                preview: ToolPreview::default(),
            }],
        });
        assert_eq!(spoken.observe(&view), ["Command finished"]);
    }

    #[test]
    fn a_question_is_announced_once() {
        let mut view = TurnView::default();
        let mut spoken = Spoken::default();
        view.apply(StreamFrame::Question {
            call_id: "question-1".to_owned(),
            questions: Vec::new(),
        });
        assert_eq!(
            spoken.observe(&view),
            ["The assistant is asking a question"]
        );
        assert_eq!(spoken.observe(&view), Vec::<String>::new());
    }
}
