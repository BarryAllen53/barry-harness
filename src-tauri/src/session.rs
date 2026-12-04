use std::sync::atomic::{AtomicU64, Ordering};

use bh_store::StoredMessage;
use bh_types::{
    ContentBlock, Message, ModelRef, Role, TextBlock, ToolCallId, ToolResultBlock, ToolResultPart,
};
use tokio_util::sync::CancellationToken;

const CLOSED_DURING_CALL: &str =
    "The app closed or lost its connection before this tool finished, so its result was not saved.";
const TEXT_CALL_PREFIX: &str = "text-";

static TURNS_STARTED: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Default)]
pub struct Conversation {
    messages: Vec<Message>,
    state: TurnState,
}

#[derive(Debug, Default)]
enum TurnState {
    #[default]
    Idle,
    Running(RunningTurn),
}

#[derive(Debug)]
struct RunningTurn {
    turn: u64,
    cancel: CancellationToken,
    user: Message,
    origin: ModelRef,
}

#[derive(Debug)]
pub struct TurnTicket {
    pub turn: u64,
    pub cancel: CancellationToken,
    pub history: Vec<Message>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnBusy;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Commit {
    Appended,
    Discarded,
    Stale,
}

impl Conversation {
    pub fn seed(messages: Vec<Message>) -> Self {
        Self {
            messages,
            state: TurnState::Idle,
        }
    }

    pub fn begin(
        &mut self,
        prompt: String,
        origin: ModelRef,
        attachments: Vec<ContentBlock>,
    ) -> Result<TurnTicket, TurnBusy> {
        if matches!(self.state, TurnState::Running(_)) {
            return Err(TurnBusy);
        }
        let turn = TURNS_STARTED.fetch_add(1, Ordering::Relaxed) + 1;
        let mut blocks = Vec::with_capacity(attachments.len() + 1);
        blocks.push(ContentBlock::Text(TextBlock { text: prompt }));
        blocks.extend(attachments);
        let user = Message {
            role: Role::User,
            blocks,
            origin: None,
        };
        let mut history = Vec::with_capacity(self.messages.len() + 1);
        history.extend_from_slice(&self.messages);
        history.push(user.clone());
        let cancel = CancellationToken::new();
        self.state = TurnState::Running(RunningTurn {
            turn,
            cancel: cancel.clone(),
            user,
            origin,
        });
        Ok(TurnTicket {
            turn,
            cancel,
            history,
        })
    }

    pub fn is_running(&self) -> bool {
        matches!(self.state, TurnState::Running(_))
    }

    pub fn cancel(&self) -> bool {
        match &self.state {
            TurnState::Running(running) => {
                running.cancel.cancel();
                true
            }
            TurnState::Idle => false,
        }
    }

    pub fn finish(&mut self, turn: u64, mut messages: Vec<Message>) -> Commit {
        let running = match std::mem::take(&mut self.state) {
            TurnState::Running(running) if running.turn == turn => running,
            other => {
                self.state = other;
                return Commit::Stale;
            }
        };
        let visible = messages
            .iter()
            .any(|message| has_visible_text(&message.blocks));
        let tool_activity = messages.iter().any(|message| {
            message.blocks.iter().any(|block| {
                matches!(
                    block,
                    ContentBlock::ToolUse(_) | ContentBlock::ToolResult(_)
                )
            })
        });
        if !visible && !tool_activity {
            return Commit::Discarded;
        }
        for message in &mut messages {
            if message.role == Role::Assistant {
                message.origin = Some(running.origin.clone());
            }
        }
        self.messages.push(running.user);
        self.messages.extend(messages);
        Commit::Appended
    }
}

pub fn messages_from(stored: &[StoredMessage]) -> Vec<Message> {
    let messages = stored
        .iter()
        .map(|message| Message {
            role: if message.role == "assistant" {
                Role::Assistant
            } else {
                Role::User
            },
            blocks: message.blocks.clone().unwrap_or_else(|| {
                vec![ContentBlock::Text(TextBlock {
                    text: message.text.clone(),
                })]
            }),
            origin: None,
        })
        .collect();
    close_unanswered_calls(messages)
}

fn close_unanswered_calls(messages: Vec<Message>) -> Vec<Message> {
    let mut repaired = Vec::with_capacity(messages.len());
    let mut remaining = messages.into_iter().peekable();
    while let Some(message) = remaining.next() {
        let missing = if message.role == Role::Assistant {
            unanswered_calls(&message, remaining.peek())
        } else {
            Vec::new()
        };
        repaired.push(message);
        if missing.is_empty() {
            continue;
        }
        let results = missing.into_iter().map(closed_result);
        match remaining.peek_mut() {
            Some(next) if next.role == Role::User => {
                let answered = next
                    .blocks
                    .iter()
                    .take_while(|block| matches!(block, ContentBlock::ToolResult(_)))
                    .count();
                next.blocks.splice(answered..answered, results);
            }
            _ => repaired.push(Message {
                role: Role::User,
                blocks: results.collect(),
                origin: None,
            }),
        }
    }
    repaired
}

fn unanswered_calls(message: &Message, next: Option<&Message>) -> Vec<ToolCallId> {
    let mut answered: Vec<String> = Vec::new();
    for block in next
        .filter(|next| next.role == Role::User)
        .into_iter()
        .flat_map(|next| &next.blocks)
    {
        match block {
            ContentBlock::ToolResult(result) => {
                answered.push(result.call_id.as_str().to_owned());
            }
            ContentBlock::Text(text) => {
                if let Some(entries) = crate::context_reduction::parse_text_results(&text.text) {
                    answered.extend(entries.into_iter().map(|(id, _, _)| id));
                }
            }
            _ => {}
        }
    }
    message
        .blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse(call)
                if !call.call_id.as_str().starts_with(TEXT_CALL_PREFIX)
                    && !answered.iter().any(|id| id == call.call_id.as_str()) =>
            {
                Some(call.call_id.clone())
            }
            _ => None,
        })
        .collect()
}

fn closed_result(call_id: ToolCallId) -> ContentBlock {
    ContentBlock::ToolResult(ToolResultBlock {
        call_id,
        content: vec![ToolResultPart::Text {
            text: CLOSED_DURING_CALL.to_owned(),
        }],
        is_error: true,
    })
}

fn has_visible_text(blocks: &[ContentBlock]) -> bool {
    blocks
        .iter()
        .any(|block| matches!(block, ContentBlock::Text(text) if !text.text.trim().is_empty()))
}

#[cfg(test)]
mod tests {
    use bh_store::Store;
    use bh_types::{ContentBlock, JsonText, Role, TextBlock, ToolCallId, ToolUseBlock};

    use super::{CLOSED_DURING_CALL, messages_from};

    fn call(id: &str) -> ContentBlock {
        ContentBlock::ToolUse(ToolUseBlock {
            call_id: ToolCallId::new(id),
            name: "project_check".to_owned(),
            arguments: JsonText::new(r#"{"kind":"test"}"#.to_owned()).unwrap(),
            provider_item_id: None,
        })
    }

    fn answer(id: &str, text: &str) -> ContentBlock {
        ContentBlock::ToolResult(bh_types::ToolResultBlock {
            call_id: ToolCallId::new(id),
            content: vec![bh_types::ToolResultPart::Text {
                text: text.to_owned(),
            }],
            is_error: false,
        })
    }

    fn text(value: &str) -> ContentBlock {
        ContentBlock::Text(TextBlock {
            text: value.to_owned(),
        })
    }

    fn persisted(turns: &[(&str, Vec<ContentBlock>)]) -> Vec<bh_types::Message> {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "bh-session-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("store.json");
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "title", None).unwrap();
        for (role, blocks) in turns {
            store
                .append_message("s-1", "title", role, "", Some(blocks.clone()))
                .unwrap();
        }
        let loaded = messages_from(&store.messages("s-1").unwrap());
        drop(store);
        std::fs::remove_dir_all(directory).ok();
        loaded
    }

    fn assert_paired(messages: &[bh_types::Message]) {
        for (index, message) in messages.iter().enumerate() {
            for block in &message.blocks {
                let ContentBlock::ToolUse(call) = block else {
                    continue;
                };
                let next = messages.get(index + 1).expect("a message follows the call");
                assert_eq!(next.role, Role::User);
                let leading = next
                    .blocks
                    .iter()
                    .take_while(|block| matches!(block, ContentBlock::ToolResult(_)));
                assert!(leading.into_iter().any(|block| matches!(
                    block,
                    ContentBlock::ToolResult(result) if result.call_id == call.call_id
                )));
            }
        }
    }

    #[test]
    fn a_trailing_call_without_a_result_gets_an_error_result() {
        let messages = persisted(&[
            ("user", vec![text("run the tests")]),
            ("assistant", vec![text("Running."), call("call-1")]),
        ]);
        assert_eq!(messages.len(), 3);
        assert_paired(&messages);
        let ContentBlock::ToolResult(result) = &messages[2].blocks[0] else {
            panic!("a result closes the call");
        };
        assert!(result.is_error);
        assert!(matches!(
            &result.content[0],
            bh_types::ToolResultPart::Text { text } if text == CLOSED_DURING_CALL
        ));
    }

    #[test]
    fn a_call_followed_by_a_new_prompt_gets_its_result_before_the_prompt() {
        let messages = persisted(&[
            ("assistant", vec![call("call-1"), call("call-2")]),
            ("user", vec![text("try again")]),
        ]);
        assert_eq!(messages.len(), 2);
        assert_paired(&messages);
        assert_eq!(messages[1].blocks.len(), 3);
        assert!(matches!(messages[1].blocks[2], ContentBlock::Text(_)));
    }

    #[test]
    fn only_the_missing_results_are_added_after_the_existing_ones() {
        let messages = persisted(&[
            ("assistant", vec![call("call-1"), call("call-2")]),
            ("user", vec![answer("call-2", "done")]),
        ]);
        assert_eq!(messages.len(), 2);
        assert_paired(&messages);
        assert_eq!(messages[1].blocks.len(), 2);
        assert!(matches!(
            &messages[1].blocks[0],
            ContentBlock::ToolResult(result) if result.call_id.as_str() == "call-2" && !result.is_error
        ));
    }

    #[test]
    fn an_interruption_after_the_first_of_several_results_keeps_it_and_closes_the_rest() {
        let messages = persisted(&[
            ("user", vec![text("review")]),
            (
                "assistant",
                vec![call("call-1"), call("call-2"), call("call-3")],
            ),
            ("user", vec![answer("call-1", "reviewed")]),
        ]);
        assert_eq!(messages.len(), 3);
        assert_paired(&messages);
        let ids: Vec<(&str, bool)> = messages[2]
            .blocks
            .iter()
            .map(|block| match block {
                ContentBlock::ToolResult(result) => (result.call_id.as_str(), result.is_error),
                other => panic!("only results expected, found {other:?}"),
            })
            .collect();
        assert_eq!(ids, [("call-1", false), ("call-2", true), ("call-3", true)]);
    }

    #[test]
    fn a_history_interrupted_at_every_point_loads_paired() {
        let calls = vec![call("call-1"), call("call-2"), call("call-3")];
        for answered in 0..=3 {
            let mut turns = vec![("user", vec![text("review")]), ("assistant", calls.clone())];
            if answered > 0 {
                turns.push((
                    "user",
                    (1..=answered)
                        .map(|number| answer(&format!("call-{number}"), "done"))
                        .collect(),
                ));
            }
            let messages = persisted(&turns);
            assert_paired(&messages);
            let results = &messages.last().unwrap().blocks;
            assert_eq!(results.len(), 3, "answered {answered}");
        }
    }

    #[test]
    fn a_fully_answered_history_is_left_unchanged() {
        let messages = persisted(&[
            ("assistant", vec![call("call-1")]),
            ("user", vec![answer("call-1", "done")]),
            ("assistant", vec![text("All clean.")]),
        ]);
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1].blocks.len(), 1);
        assert_paired(&messages);
    }

    #[test]
    fn a_text_tool_result_answers_its_call_without_a_fake_error_result() {
        let result =
            crate::tool_text::result_text(&[("call-1".to_owned(), true, "done".to_owned())]);
        let messages = persisted(&[
            ("assistant", vec![call("call-1")]),
            ("user", vec![text(&result)]),
        ]);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].blocks.len(), 1);
    }

    #[test]
    fn calls_written_as_text_are_not_repaired() {
        let messages = persisted(&[
            ("assistant", vec![call("text-1")]),
            ("user", vec![text("result")]),
        ]);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].blocks.len(), 1);
    }
}
