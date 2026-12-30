use bh_config::Settings;
use bh_store::{Store, StoredMessage};
use bh_types::ContentBlock;

const MAX_QUESTION_CHARS: usize = 280;
const MAX_HISTORY_CHARS: usize = 40_000;
const THANKS: [&str; 10] = [
    "thanks",
    "thank you",
    "teşekkürler",
    "teşekkür ederim",
    "sağ ol",
    "sağol",
    "hello",
    "hi",
    "merhaba",
    "selam",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Switch {
    pub provider: String,
    pub model: String,
    pub reason: &'static str,
}

fn small_talk(prompt: &str) -> bool {
    let words = prompt
        .trim()
        .trim_end_matches(['.', '!', ','])
        .to_lowercase();
    THANKS.contains(&words.as_str())
}

fn simple(prompt: &str, history: &[StoredMessage]) -> bool {
    let prompt = prompt.trim();
    if small_talk(prompt) {
        return true;
    }
    let size: usize = history.iter().map(|message| message.text.len()).sum();
    let working = history
        .iter()
        .rev()
        .take_while(|message| {
            message.role != "user"
                || message
                    .blocks
                    .iter()
                    .flatten()
                    .any(|block| matches!(block, ContentBlock::ToolResult(_)))
        })
        .flat_map(|message| message.blocks.iter().flatten())
        .any(|block| matches!(block, ContentBlock::ToolUse(_)));
    prompt.contains('?')
        && prompt.chars().count() <= MAX_QUESTION_CHARS
        && prompt.lines().count() <= 3
        && !prompt.contains(['`', '/', '\\', '{', '<', '@'])
        && size <= MAX_HISTORY_CHARS
        && !working
        && bh_router::classify(prompt).is_none()
}

fn near(spent: u64, limit: Option<u64>) -> bool {
    limit.is_some_and(|limit| spent >= limit / 5 * 4)
}

pub fn choose(
    settings: &Settings,
    store: &Store,
    session: &str,
    prompt: &str,
    attachments: bool,
) -> Option<Switch> {
    let (provider, model) = bh_config::fallback_target(&settings.saver.model)?;
    if attachments
        || settings.plan_mode
        || settings.disabled_providers.iter().any(|id| id == provider)
        || (provider, model) == (settings.provider.as_str(), settings.model.as_str())
    {
        return None;
    }
    let reason = if settings.saver.near_limit
        && (near(store.session_cost(session), settings.budget.conversation())
            || near(store.spent_last_day(), settings.budget.day()))
    {
        "a spending limit is close"
    } else if settings.saver.simple_questions
        && simple(prompt, &store.messages(session).unwrap_or_default())
    {
        "this is a simple question"
    } else {
        return None;
    };
    Some(Switch {
        provider: provider.to_owned(),
        model: model.to_owned(),
        reason,
    })
}

#[cfg(test)]
mod tests {
    use bh_types::{ContentBlock, JsonText, ToolCallId, ToolUseBlock};

    use super::{StoredMessage, near, simple};

    fn message(role: &str, text: &str, blocks: Option<Vec<ContentBlock>>) -> StoredMessage {
        StoredMessage {
            role: role.to_owned(),
            text: text.to_owned(),
            blocks,
            at: None,
        }
    }

    #[test]
    fn only_short_questions_outside_work_count_as_simple() {
        for prompt in ["Thanks!", "teşekkürler", "Ankara'nın nüfusu kaç?"] {
            assert!(simple(prompt, &[]), "{prompt}");
        }
        for prompt in [
            "evet, devam et",
            "Can you fix the parser?",
            "What does `Arc` do?",
            "Is src/main.rs right?",
        ] {
            assert!(!simple(prompt, &[]), "{prompt}");
        }
        let long = [message("assistant", &"x".repeat(50_000), None)];
        assert!(!simple("Ankara'nın nüfusu kaç?", &long));
        let call = ContentBlock::ToolUse(ToolUseBlock {
            call_id: ToolCallId::new("a"),
            provider_item_id: None,
            name: "read_file".to_owned(),
            arguments: JsonText::new("{}".to_owned()).unwrap(),
        });
        let working = [
            message("user", "do it", None),
            message("assistant", "", Some(vec![call])),
            message("assistant", "Shall I go on?", None),
        ];
        assert!(!simple("Ankara'nın nüfusu kaç?", &working));
        assert!(simple("Thank you.", &working));
    }

    #[test]
    fn a_limit_is_close_from_four_fifths_on() {
        assert!(near(80, Some(100)));
        assert!(!near(79, Some(100)));
        assert!(!near(1_000, None));
    }
}
