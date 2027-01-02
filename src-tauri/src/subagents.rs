pub(crate) mod custom;
mod runtime;
pub use runtime::{ResolvedChild, RoleResolver, Runtime, continue_spec, execute, spec};

use bh_types::ipc::{CompletedBlock, StreamFrame, UiEvent};

use crate::{run_context::RunContext, turn::FrameSink};

pub struct RunSink<'a> {
    pub target: &'a dyn FrameSink,
    pub context: &'a RunContext,
}

impl FrameSink for RunSink<'_> {
    fn send(&self, mut frame: StreamFrame) -> Result<(), String> {
        if let StreamFrame::Usage(usage) = &mut frame {
            if let Some(tokens) = self.context.context_limit() {
                usage.context = Some(bh_types::ipc::ContextLimit {
                    tokens: Some(tokens),
                    source: bh_types::ipc::LimitSource::Provider,
                });
            }
            self.context.note_usage(usage.clone());
        }
        let Some(role) = self.context.role else {
            return self.target.send(frame);
        };
        let parent_call_id = self
            .context
            .parent_call_id
            .as_ref()
            .ok_or("The child run has no parent call.")?;
        match &mut frame {
            StreamFrame::Approval { call_id, .. } | StreamFrame::Question { call_id, .. } => {
                *call_id = self.context.approval_id(call_id);
            }
            StreamFrame::Batch { events } => {
                for event in events {
                    match event {
                        UiEvent::ToolCall { call_id, .. }
                        | UiEvent::ToolResult { call_id, .. }
                        | UiEvent::PowerShellStarted { call_id, .. }
                        | UiEvent::ToolOutput { call_id, .. }
                        | UiEvent::ToolExit { call_id, .. }
                        | UiEvent::BlockDone {
                            block:
                                CompletedBlock::ToolUse { call_id, .. }
                                | CompletedBlock::ToolResult { call_id, .. },
                            ..
                        } => {
                            *call_id = self.context.approval_id(call_id);
                        }
                        UiEvent::Subagent { .. } => {
                            return Err("Nested child activity is not supported.".to_owned());
                        }
                        _ => {}
                    }
                }
            }
            StreamFrame::MessageRead { .. }
            | StreamFrame::Usage(_)
            | StreamFrame::Closed { .. } => {}
        }
        self.target.send(StreamFrame::Batch {
            events: vec![UiEvent::Subagent {
                run_id: self.context.id.clone(),
                parent_call_id: parent_call_id.clone(),
                role: role.name().to_owned(),
                frame: Box::new(frame),
            }],
        })
    }
}

#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod runtime_tests;

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use bh_router::AgentRole;
    use bh_types::ipc::{RequestUsage, StreamFrame, ToolPreview, UiEvent};

    use super::RunSink;
    use crate::{run_context::RunContext, turn::FrameSink};

    #[derive(Default)]
    pub(super) struct Recording(Mutex<Vec<StreamFrame>>);

    impl Recording {
        pub(super) fn len(&self) -> usize {
            self.0.lock().unwrap().len()
        }

        pub(super) fn events(&self) -> Vec<UiEvent> {
            self.0
                .lock()
                .unwrap()
                .iter()
                .filter_map(|frame| match frame {
                    StreamFrame::Batch { events } => Some(events.clone()),
                    _ => None,
                })
                .flatten()
                .collect()
        }

        pub(super) fn tool_results(&self) -> Vec<(String, bool)> {
            fn walk(frame: &StreamFrame, found: &mut Vec<(String, bool)>) {
                let StreamFrame::Batch { events } = frame else {
                    return;
                };
                for event in events {
                    match event {
                        UiEvent::ToolResult { name, ok, .. } => found.push((name.clone(), *ok)),
                        UiEvent::Subagent { frame, .. } => walk(frame, found),
                        _ => {}
                    }
                }
            }
            let mut found = Vec::new();
            for frame in self.0.lock().unwrap().iter() {
                walk(frame, &mut found);
            }
            found
        }
    }

    impl FrameSink for Recording {
        fn send(&self, frame: StreamFrame) -> Result<(), String> {
            self.0.lock().unwrap().push(frame);
            Ok(())
        }
    }

    #[test]
    fn child_ui_ids_and_approval_keys_share_one_namespace() {
        let parent = RunContext::root("root".to_owned());
        let child = parent
            .claim_start(AgentRole::Implementer)
            .unwrap()
            .child("child-1".to_owned(), "delegate-1".to_owned());
        let recording = Recording::default();
        let sink = RunSink {
            target: &recording,
            context: &child,
        };
        let preview = ToolPreview {
            title: "Write a file".to_owned(),
            ..ToolPreview::default()
        };
        sink.send(StreamFrame::Batch {
            events: vec![UiEvent::ToolCall {
                index: 0,
                call_id: "same-id".to_owned(),
                name: "write_file".to_owned(),
                preview: preview.clone(),
            }],
        })
        .unwrap();
        sink.send(StreamFrame::Approval {
            call_id: "same-id".to_owned(),
            name: "write_file".to_owned(),
            preview,
            parts: Vec::new(),
        })
        .unwrap();
        let frames = recording.0.lock().unwrap();
        let StreamFrame::Batch { events } = &frames[0] else {
            panic!("nested batch expected")
        };
        let UiEvent::Subagent {
            run_id,
            parent_call_id,
            frame,
            ..
        } = &events[0]
        else {
            panic!("child expected")
        };
        assert_eq!(run_id, "child-1");
        assert_eq!(parent_call_id, "delegate-1");
        let StreamFrame::Batch { events } = frame.as_ref() else {
            panic!("tool batch expected")
        };
        assert!(
            matches!(&events[0], UiEvent::ToolCall { call_id, .. } if call_id == "child-1:same-id")
        );
        let StreamFrame::Batch { events } = &frames[1] else {
            panic!("nested approval expected")
        };
        assert!(
            matches!(&events[0], UiEvent::Subagent { frame, .. } if matches!(frame.as_ref(), StreamFrame::Approval { call_id, .. } if call_id == &child.approval_id("same-id")))
        );
    }

    #[test]
    fn child_usage_is_not_emitted_as_parent_context_usage() {
        let parent = RunContext::root("root".to_owned());
        let child = parent
            .claim_start(AgentRole::Researcher)
            .unwrap()
            .child("child-1".to_owned(), "delegate-1".to_owned());
        let recording = Recording::default();
        let sink = RunSink {
            target: &recording,
            context: &child,
        };
        sink.send(StreamFrame::Usage(RequestUsage {
            totals: None,
            cache: None,
            usage: None,
            context: Some(bh_types::ipc::ContextLimit {
                tokens: Some(5000),
                source: bh_types::ipc::LimitSource::BuiltIn,
            }),
        }))
        .unwrap();
        assert!(
            matches!(&recording.0.lock().unwrap()[0], StreamFrame::Batch { events } if matches!(&events[0], UiEvent::Subagent { frame, .. } if matches!(frame.as_ref(), StreamFrame::Usage(_))))
        );
        assert_eq!(parent.usages(), Vec::<RequestUsage>::new());
        assert_eq!(child.usages().len(), 1);
        assert!(child.usages()[0].usage.is_none());
    }
}
