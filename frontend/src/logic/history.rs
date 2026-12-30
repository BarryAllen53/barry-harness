use bh_types::{
    ContentBlock, StopReason,
    ipc::{CloseReason, CompletedBlock, StreamFrame, ToolPreview, UiEvent},
};

use crate::{ipc::StoredMessage, logic::reducer::TurnView};

#[derive(Clone, Debug)]
pub enum Replayed {
    User {
        text: String,
        attachments: Vec<String>,
        at: Option<i64>,
    },
    Assistant {
        view: Box<TurnView>,
        started: Option<i64>,
        ended: Option<i64>,
    },
}

pub fn replay(messages: &[StoredMessage]) -> Vec<Replayed> {
    let mut items: Vec<Replayed> = Vec::with_capacity(messages.len());
    let mut owners: Vec<(String, usize)> = Vec::new();
    let mut asked = None;
    for message in messages {
        if message.role == "assistant" {
            if !matches!(items.last(), Some(Replayed::Assistant { .. })) {
                items.push(Replayed::Assistant {
                    view: Box::default(),
                    started: asked,
                    ended: None,
                });
            }
            let slot = items.len() - 1;
            if let Some(Replayed::Assistant { ended, .. }) = items.last_mut() {
                *ended = message.at.or(*ended);
            }
            let events = assistant_events(message);
            if !events.is_empty() {
                apply_to(&mut items, slot, events);
            }
            for block in message.blocks.iter().flatten() {
                if let ContentBlock::ToolUse(call) = block {
                    owners.push((call.call_id.as_str().to_owned(), slot));
                }
            }
            continue;
        }
        if attach_tool_text(&mut items, &mut owners, &message.text) {
            continue;
        }
        attach_tool_blocks(&mut items, &mut owners, message);
        let attachments = attachment_labels(message);
        if !message.text.trim().is_empty() || !attachments.is_empty() {
            asked = message.at;
            items.push(Replayed::User {
                text: message.text.clone(),
                attachments,
                at: message.at,
            });
        }
    }
    for item in &mut items {
        if let Replayed::Assistant { view, .. } = item {
            view.apply(StreamFrame::Closed {
                reason: CloseReason::Completed {
                    stop_reason: StopReason::EndTurn,
                },
            });
        }
    }
    items
}

fn assistant_events(message: &StoredMessage) -> Vec<UiEvent> {
    match &message.blocks {
        Some(blocks) => blocks
            .iter()
            .enumerate()
            .filter_map(|(index, block)| {
                completed_of(block).map(|completed| UiEvent::BlockDone {
                    index: u32::try_from(index).unwrap_or(0),
                    block: completed,
                })
            })
            .collect(),
        None if !message.text.is_empty() => vec![UiEvent::BlockDone {
            index: 0,
            block: CompletedBlock::Text {
                text: message.text.clone(),
            },
        }],
        None => Vec::new(),
    }
}

fn apply_to(items: &mut [Replayed], slot: usize, events: Vec<UiEvent>) {
    if let Some(Replayed::Assistant { view, .. }) = items.get_mut(slot) {
        view.apply(StreamFrame::Batch { events });
    }
}

fn attach_tool_text(items: &mut [Replayed], owners: &mut Vec<(String, usize)>, text: &str) -> bool {
    let Some(parsed) = crate::logic::tool_text::results(text) else {
        return false;
    };
    let mut attached = false;
    for entry in parsed {
        let Some(position) = owners
            .iter()
            .rposition(|(call_id, _)| *call_id == entry.call_id)
        else {
            continue;
        };
        let (_, slot) = owners.remove(position);
        attached = true;
        let completed = CompletedBlock::ToolResult {
            call_id: entry.call_id,
            name: String::new(),
            ok: entry.ok,
            preview: ToolPreview {
                title: "Tool result".to_owned(),
                note: Some(entry.content),
                ..ToolPreview::default()
            },
        };
        apply_to(
            items,
            slot,
            vec![UiEvent::BlockDone {
                index: 0,
                block: completed,
            }],
        );
    }
    attached
}

fn attach_tool_blocks(
    items: &mut [Replayed],
    owners: &mut Vec<(String, usize)>,
    message: &StoredMessage,
) {
    for block in message.blocks.iter().flatten() {
        let ContentBlock::ToolResult(result) = block else {
            continue;
        };
        let Some(position) = owners
            .iter()
            .position(|(call_id, _)| call_id == result.call_id.as_str())
        else {
            continue;
        };
        let (_, slot) = owners.remove(position);
        let Some(completed) = completed_of(block) else {
            continue;
        };
        apply_to(
            items,
            slot,
            vec![UiEvent::BlockDone {
                index: 0,
                block: completed,
            }],
        );
    }
}

fn completed_of(block: &ContentBlock) -> Option<CompletedBlock> {
    match block {
        ContentBlock::Text(text) => Some(CompletedBlock::Text {
            text: text.text.clone(),
        }),
        ContentBlock::Reasoning(reasoning) => Some(CompletedBlock::Reasoning {
            summary: reasoning.summary.clone().unwrap_or_default(),
        }),
        ContentBlock::ToolUse(call) => Some(CompletedBlock::ToolUse {
            call_id: call.call_id.as_str().to_owned(),
            name: call.name.clone(),
            input: call.arguments.as_str().to_owned(),
        }),
        ContentBlock::ToolResult(result) => Some(CompletedBlock::ToolResult {
            call_id: result.call_id.as_str().to_owned(),
            name: String::new(),
            ok: !result.is_error,
            preview: ToolPreview {
                title: "Tool result".to_owned(),
                note: Some(tool_result_text(result)),
                ..ToolPreview::default()
            },
        }),
        ContentBlock::Image(_) => None,
    }
}

fn tool_result_text(result: &bh_types::ToolResultBlock) -> String {
    result
        .content
        .iter()
        .map(|part| match part {
            bh_types::ToolResultPart::Text { text } => text.as_str(),
            bh_types::ToolResultPart::Image(_) => "[image]",
            bh_types::ToolResultPart::Media(_) => "[media]",
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn attachment_labels(message: &StoredMessage) -> Vec<String> {
    message
        .blocks
        .iter()
        .flatten()
        .filter_map(|block| match block {
            ContentBlock::Image(image) => Some(image_label(&image.media_type)),
            ContentBlock::Text(text) => attachment_text_name(&text.text),
            _ => None,
        })
        .collect()
}

fn image_label(media_type: &str) -> String {
    let kind = media_type
        .strip_prefix("image/")
        .unwrap_or(media_type)
        .to_ascii_uppercase();
    format!("image ({kind})")
}

fn attachment_text_name(text: &str) -> Option<String> {
    let rest = text.strip_prefix("<attachment name=\"")?;
    let (name, _) = rest.split_once('"')?;
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use bh_types::ipc::{CompletedBlock, StreamFrame, ToolPreview, UiEvent};
    use serde_json::json;

    use super::{Replayed, replay};
    use crate::{
        ipc::StoredMessage,
        logic::reducer::{Step, ToolState, TurnView},
    };

    fn stored(role: &str, text: &str, blocks: &serde_json::Value) -> StoredMessage {
        serde_json::from_value(json!({ "role": role, "text": text, "blocks": blocks }))
            .expect("a stored message")
    }

    fn reasoning(summary: &str) -> serde_json::Value {
        json!({ "type": "reasoning", "provider": "anthropic", "raw": {}, "summary": summary })
    }

    fn text(text: &str) -> serde_json::Value {
        json!({ "type": "text", "text": text })
    }

    fn tool_use(call_id: &str, name: &str) -> serde_json::Value {
        json!({
            "type": "tool_use",
            "call_id": call_id,
            "name": name,
            "arguments": "{}",
            "provider_item_id": null
        })
    }

    fn tool_result(call_id: &str) -> serde_json::Value {
        json!({
            "type": "tool_result",
            "call_id": call_id,
            "content": [{ "type": "text", "text": "done" }],
            "is_error": false
        })
    }

    fn two_iteration_turn() -> Vec<StoredMessage> {
        vec![
            stored("user", "Fix it", &json!([text("Fix it")])),
            stored(
                "assistant",
                "",
                &json!([
                    reasoning("Look first."),
                    text("Reading."),
                    tool_use("a", "read_file")
                ]),
            ),
            stored("user", "", &json!([tool_result("a")])),
            stored(
                "assistant",
                "",
                &json!([reasoning("Now edit."), tool_use("b", "edit_file")]),
            ),
            stored("user", "", &json!([tool_result("b")])),
            stored("assistant", "", &json!([text("All fixed.")])),
        ]
    }

    fn assistant_views(items: Vec<Replayed>) -> Vec<TurnView> {
        items
            .into_iter()
            .filter_map(|item| match item {
                Replayed::Assistant { view, .. } => Some(*view),
                Replayed::User { .. } => None,
            })
            .collect()
    }

    fn live_view() -> TurnView {
        let mut view = TurnView::default();
        let tool = |index, call_id: &str, name: &str| UiEvent::ToolCall {
            index,
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            preview: ToolPreview::default(),
        };
        let done = |index, block| UiEvent::BlockDone { index, block };
        view.apply(StreamFrame::Batch {
            events: vec![
                UiEvent::ReasoningDelta {
                    index: 0,
                    text: "Look first.".to_owned(),
                },
                done(
                    0,
                    CompletedBlock::Reasoning {
                        summary: String::new(),
                    },
                ),
                UiEvent::TextDelta {
                    index: 1,
                    text: "Reading.".to_owned(),
                },
                done(
                    1,
                    CompletedBlock::Text {
                        text: String::new(),
                    },
                ),
                tool(2, "a", "read_file"),
                UiEvent::ToolResult {
                    call_id: "a".to_owned(),
                    name: "read_file".to_owned(),
                    ok: true,
                    preview: ToolPreview::default(),
                },
                UiEvent::ReasoningDelta {
                    index: 0,
                    text: "Now edit.".to_owned(),
                },
                done(
                    0,
                    CompletedBlock::Reasoning {
                        summary: String::new(),
                    },
                ),
                tool(1, "b", "edit_file"),
                UiEvent::ToolResult {
                    call_id: "b".to_owned(),
                    name: "edit_file".to_owned(),
                    ok: true,
                    preview: ToolPreview::default(),
                },
                done(
                    0,
                    CompletedBlock::Text {
                        text: "All fixed.".to_owned(),
                    },
                ),
            ],
        });
        view
    }

    #[test]
    fn the_iterations_of_one_turn_replay_as_a_single_assistant_entry() {
        let items = replay(&two_iteration_turn());
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[0], Replayed::User { text, .. } if text == "Fix it"));
        let views = assistant_views(items);
        assert_eq!(views.len(), 1);
        let tools = views[0].tools();
        assert_eq!(tools.len(), 2);
        assert!(tools.iter().all(|line| line.state == ToolState::Ok));
        assert_eq!(tools[0].preview.note.as_deref(), Some("done"));
    }

    #[test]
    fn a_replayed_turn_has_the_same_steps_as_the_live_one() {
        let replayed = assistant_views(replay(&two_iteration_turn()));
        let live = live_view();
        assert_eq!(replayed[0].steps(), live.steps());
        assert_eq!(
            replayed[0].steps(),
            vec![
                Step::Reasoning(1),
                Step::Text(2),
                Step::Tool("3".to_owned()),
                Step::Reasoning(4),
                Step::Tool("5".to_owned()),
                Step::Text(6),
            ]
        );
    }

    #[test]
    fn the_last_text_stays_outside_the_folded_steps() {
        let answered = assistant_views(replay(&two_iteration_turn()));
        let (work, answer) = answered[0].split_steps(true);
        assert_eq!(work.len(), 5);
        assert_eq!(answer, [Step::Text(6)]);

        let mut messages = two_iteration_turn();
        messages.truncate(3);
        let cut = assistant_views(replay(&messages));
        let (work, answer) = cut[0].split_steps(true);
        assert_eq!(work, [Step::Reasoning(1), Step::Tool("3".to_owned())]);
        assert_eq!(answer, [Step::Text(2)]);
        assert_eq!(cut[0].split_steps(false).1, []);
    }

    #[test]
    fn a_reply_lasts_from_the_question_to_its_last_message() {
        let mut messages = two_iteration_turn();
        for (at, message) in (100..).step_by(20).zip(&mut messages) {
            message.at = Some(at);
        }
        let last = messages.last().and_then(|message| message.at);
        let items = replay(&messages);
        let Replayed::Assistant { started, ended, .. } = &items[1] else {
            panic!("expected an assistant entry");
        };
        assert_eq!((*started, *ended), (Some(100), last));
    }

    #[test]
    fn a_new_user_message_starts_a_new_assistant_entry() {
        let mut messages = two_iteration_turn();
        messages.push(stored("user", "Thanks", &json!([text("Thanks")])));
        messages.push(stored("assistant", "", &json!([text("Anytime.")])));
        let items = replay(&messages);
        assert_eq!(items.len(), 4);
        assert_eq!(assistant_views(items).len(), 2);
    }

    #[test]
    fn stored_attachments_keep_a_label_when_the_session_is_reloaded() {
        let messages = vec![stored(
            "user",
            "look",
            &json!([
                text("look"),
                { "type": "image", "media_type": "image/png", "data": "AA==" },
                text("<attachment name=\"report.pdf\">\nnotes\n</attachment>")
            ]),
        )];
        let items = replay(&messages);
        let Replayed::User { attachments, .. } = &items[0] else {
            panic!("expected a user entry");
        };
        assert_eq!(attachments, &["image (PNG)", "report.pdf"]);
    }

    #[test]
    fn replayed_reasoning_has_no_duration() {
        let views = assistant_views(replay(&two_iteration_turn()));
        let block = views[0].reasoning_at(1).expect("a reasoning block");
        assert_eq!(block.text, "Look first.");
        assert_eq!(block.elapsed_ms, None);
        assert!(block.done);
    }
}
