use bh_types::{
    StopReason,
    ipc::{CloseReason, ErrorEnvelope},
};

use crate::logic::reducer::TurnView;

const NO_ANSWER: &str = "Barry did not send an answer. Press Try again.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    Complete,
    NoAnswer,
    CutOff,
    Refused,
    Stopped,
    Failed(ErrorEnvelope),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalMessage {
    pub paragraphs: Vec<String>,
    pub ending: Ending,
    pub word_count: usize,
}

impl FinalMessage {
    pub fn assemble(view: &TurnView) -> Option<Self> {
        let ending = match view.outcome()? {
            CloseReason::Completed {
                stop_reason: StopReason::MaxTokens | StopReason::ContextExceeded,
            } => Ending::CutOff,
            CloseReason::Completed {
                stop_reason: StopReason::Refusal,
            } => Ending::Refused,
            CloseReason::Completed { .. } => Ending::Complete,
            CloseReason::Cancelled => Ending::Stopped,
            CloseReason::Failed { error } => Ending::Failed(error.clone()),
        };
        let answer = view.answer_text();
        let answer_paragraphs = paragraphs(&answer);
        let ending = if ending == Ending::Complete
            && answer_paragraphs.is_empty()
            && view.tools().is_empty()
        {
            Ending::NoAnswer
        } else {
            ending
        };
        Some(Self {
            paragraphs: answer_paragraphs,
            ending,
            word_count: word_count(&answer),
        })
    }

    pub fn announcement(&self) -> String {
        match &self.ending {
            Ending::Complete => format!("Response complete, {}", count_words(self.word_count)),
            Ending::NoAnswer => NO_ANSWER.to_owned(),
            Ending::CutOff => format!(
                "Response cut off at the length limit, {}",
                count_words(self.word_count)
            ),
            Ending::Refused => "The model declined to answer".to_owned(),
            Ending::Stopped if self.paragraphs.is_empty() => "Stopped".to_owned(),
            Ending::Stopped => "Stopped. Partial response kept".to_owned(),
            Ending::Failed(error) => format!("Error: {}", error.message),
        }
    }

    pub fn chip(&self) -> Option<&'static str> {
        match self.ending {
            Ending::Complete | Ending::Failed(_) => None,
            Ending::NoAnswer => Some(NO_ANSWER),
            Ending::CutOff => Some("Response cut off at the length limit"),
            Ending::Refused => Some("The model declined to answer"),
            Ending::Stopped => Some("Stopped by you"),
        }
    }
}

pub fn paragraphs(text: &str) -> Vec<String> {
    let normalized = text.replace("\r\n", "\n");
    normalized
        .split("\n\n")
        .map(str::trim)
        .filter(|paragraph| !paragraph.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

fn count_words(count: usize) -> String {
    if count == 1 {
        "1 word".to_owned()
    } else {
        format!("{count} words")
    }
}

pub fn reasoning_label(elapsed_ms: Option<u64>) -> String {
    match elapsed_ms {
        None => "Reasoning".to_owned(),
        Some(ms) if ms < 1_000 => "Reasoned for less than a second".to_owned(),
        Some(ms) => {
            let seconds = (ms + 500) / 1_000;
            if seconds == 1 {
                "Reasoned for 1 second".to_owned()
            } else {
                format!("Reasoned for {seconds} seconds")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use bh_types::{
        StopReason,
        ipc::{CloseReason, CompletedBlock, StreamFrame, ToolPreview, UiEvent},
    };

    use super::{Ending, FinalMessage, reasoning_label};
    use crate::logic::reducer::TurnView;

    fn closed(events: Vec<UiEvent>, stop_reason: StopReason) -> TurnView {
        let mut view = TurnView::default();
        view.apply(StreamFrame::Batch { events });
        view.apply(StreamFrame::Closed {
            reason: CloseReason::Completed { stop_reason },
        });
        view
    }

    fn block(index: u32, block: CompletedBlock) -> UiEvent {
        UiEvent::BlockDone { index, block }
    }

    #[test]
    fn a_finished_message_without_an_answer_says_so() {
        let view = closed(Vec::new(), StopReason::EndTurn);
        let message = FinalMessage::assemble(&view).expect("the turn is closed");
        assert_eq!(message.ending, Ending::NoAnswer);
        assert_eq!(
            message.chip(),
            Some("Barry did not send an answer. Press Try again.")
        );
        assert_eq!(
            message.announcement(),
            "Barry did not send an answer. Press Try again."
        );
    }

    #[test]
    fn a_blank_answer_counts_as_no_answer() {
        let view = closed(
            vec![block(
                0,
                CompletedBlock::Text {
                    text: " 
"
                    .to_owned(),
                },
            )],
            StopReason::EndTurn,
        );
        let message = FinalMessage::assemble(&view).expect("the turn is closed");
        assert_eq!(message.ending, Ending::NoAnswer);
    }

    #[test]
    fn an_answer_keeps_the_message_complete_and_a_thought_alone_does_not() {
        let answered = closed(
            vec![block(
                0,
                CompletedBlock::Text {
                    text: "Hi".to_owned(),
                },
            )],
            StopReason::EndTurn,
        );
        assert_eq!(
            FinalMessage::assemble(&answered).map(|message| message.ending),
            Some(Ending::Complete)
        );
        let thought = closed(
            vec![block(
                0,
                CompletedBlock::Reasoning {
                    summary: "Thinking".to_owned(),
                },
            )],
            StopReason::EndTurn,
        );
        let message = FinalMessage::assemble(&thought).expect("the turn is closed");
        assert_eq!(message.ending, Ending::NoAnswer);
    }

    #[test]
    fn a_thought_that_led_to_tools_is_not_a_missing_answer() {
        let view = closed(
            vec![
                block(
                    0,
                    CompletedBlock::Reasoning {
                        summary: "Look first.".to_owned(),
                    },
                ),
                UiEvent::ToolCall {
                    index: 1,
                    call_id: "a".to_owned(),
                    name: "read_file".to_owned(),
                    preview: ToolPreview::default(),
                },
            ],
            StopReason::EndTurn,
        );
        assert_eq!(
            FinalMessage::assemble(&view).map(|message| message.ending),
            Some(Ending::Complete)
        );
    }

    #[test]
    fn reasoning_labels_use_plain_language() {
        assert_eq!(reasoning_label(None), "Reasoning");
        assert_eq!(
            reasoning_label(Some(400)),
            "Reasoned for less than a second"
        );
        assert_eq!(reasoning_label(Some(1_000)), "Reasoned for 1 second");
        assert_eq!(reasoning_label(Some(12_300)), "Reasoned for 12 seconds");
    }

    #[test]
    fn other_endings_are_not_reported_as_missing_answers() {
        let view = closed(Vec::new(), StopReason::MaxTokens);
        assert_eq!(
            FinalMessage::assemble(&view).map(|message| message.ending),
            Some(Ending::CutOff)
        );
    }
}
