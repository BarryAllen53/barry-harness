use bh_types::{ContentBlock, Message, Role, TextBlock, ToolResultPart};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock, PoisonError},
};

const KEEP_RECENT_MESSAGES: usize = 20;
const MIN_PREFIX_BYTES: usize = 16 * 1024;
const CEILING_TOKENS: u64 = 140_000;
const HEADINGS: [&str; 4] = ["## Decisions", "## Changes", "## Open work", "## Evidence"];
type CachedSummary = ([u8; 32], usize, String);
static SUMMARIES: OnceLock<Mutex<HashMap<String, CachedSummary>>> = OnceLock::new();

pub fn cached_summary(session: &str) -> Option<CachedSummary> {
    SUMMARIES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(session)
        .cloned()
}

pub fn remember_summary(session: &str, digest: [u8; 32], cut: usize, summary: &str) {
    let mut cache = SUMMARIES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if cache.len() >= 16
        && !cache.contains_key(session)
        && let Some(key) = cache.keys().next().cloned()
    {
        cache.remove(&key);
    }
    cache.insert(session.to_owned(), (digest, cut, summary.to_owned()));
}

pub fn forget_summary(session: &str) {
    if let Some(cache) = SUMMARIES.get() {
        cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session);
    }
}

pub struct Plan {
    pub prefix: String,
    pub user_requests: Vec<String>,
    pub cut: usize,
}

pub fn trigger_tokens(context_window: Option<u64>) -> u64 {
    context_window.map_or(CEILING_TOKENS, |window| {
        (window.saturating_mul(4) / 5).min(CEILING_TOKENS)
    })
}

pub fn plan(messages: &[Message], trigger_tokens: u64, overhead_bytes: usize) -> Option<Plan> {
    if trigger_tokens == 0 || messages.len() <= KEEP_RECENT_MESSAGES {
        return None;
    }
    let all = serde_json::to_string(messages).ok()?;
    let estimated_tokens = all.len().saturating_add(overhead_bytes) / 3;
    if u64::try_from(estimated_tokens).ok()? < trigger_tokens {
        return None;
    }
    let earliest = messages.len().saturating_sub(KEEP_RECENT_MESSAGES);
    let cut = (earliest..messages.len()).find(|&index| {
        let message = &messages[index];
        message.role == Role::Assistant
            || message.blocks.iter().all(
                |block| matches!(block, ContentBlock::Text(text) if !is_text_result(&text.text)),
            )
    })?;
    if cut < 2 {
        return None;
    }
    prefix_plan(messages, cut)
}

pub fn prefix_digest(messages: &[Message], cut: usize) -> [u8; 32] {
    use std::fmt::Write as _;
    let mut shape = String::new();
    for message in messages.iter().take(cut) {
        let _ = writeln!(shape, "{:?}", message.role);
        for block in &message.blocks {
            let _ = match block {
                ContentBlock::Text(text) => writeln!(shape, "t {}", text.text),
                ContentBlock::ToolUse(call) => writeln!(
                    shape,
                    "u {} {} {}",
                    call.call_id.as_str(),
                    call.name,
                    call.arguments.as_str()
                ),
                ContentBlock::ToolResult(result) => {
                    writeln!(shape, "r {} {}", result.call_id.as_str(), result.is_error)
                }
                ContentBlock::Image(_) => writeln!(shape, "i"),
                ContentBlock::Reasoning(_) => Ok(()),
            };
        }
    }
    bh_tools::content_digest(&shape)
}

pub fn prefix_plan(messages: &[Message], cut: usize) -> Option<Plan> {
    let older = messages.get(..cut)?;
    if older
        .iter()
        .flat_map(|message| &message.blocks)
        .any(|block| match block {
            ContentBlock::Image(_) => true,
            ContentBlock::ToolResult(result) => result
                .content
                .iter()
                .any(|part| matches!(part, ToolResultPart::Image(_))),
            _ => false,
        })
    {
        return None;
    }
    let prefix = serde_json::to_string(older).ok()?;
    if prefix.len() < MIN_PREFIX_BYTES {
        return None;
    }
    let mut user_requests = Vec::new();
    let mut pending = std::collections::HashSet::new();
    for message in older {
        for block in &message.blocks {
            match block {
                ContentBlock::ToolUse(call) if message.role == Role::Assistant => {
                    pending.insert(call.call_id.as_str().to_owned());
                }
                ContentBlock::ToolResult(result) if message.role == Role::User => {
                    pending.remove(result.call_id.as_str());
                }
                ContentBlock::Text(text) if message.role == Role::User => {
                    let results = crate::context_reduction::parse_text_results(&text.text);
                    if let Some(results) = results.filter(|entries| {
                        !entries.is_empty() && entries.iter().all(|(id, _, _)| pending.contains(id))
                    }) {
                        for (id, _, _) in results {
                            pending.remove(&id);
                        }
                    } else {
                        user_requests.push(text.text.clone());
                    }
                }
                _ => {}
            }
        }
    }
    Some(Plan {
        prefix,
        user_requests,
        cut,
    })
}

fn is_text_result(text: &str) -> bool {
    crate::context_reduction::parse_text_results(text).is_some_and(|entries| !entries.is_empty())
}

pub fn project(plan: &Plan, summary: &str, messages: &mut Vec<Message>) -> bool {
    if summary.trim().len() < 80 || !HEADINGS.iter().all(|heading| summary.contains(heading)) {
        return false;
    }
    let Ok(requests) = serde_json::to_string(&plan.user_requests) else {
        return false;
    };
    let text = format!(
        "Earlier user requests, preserved verbatim as JSON strings: {requests}\n\nThe following is a fallible summary of earlier assistant and tool activity. Verify details against files and tools when needed.\n{summary}"
    );
    if text.len().saturating_mul(2) >= plan.prefix.len() {
        return false;
    }
    messages.splice(
        ..plan.cut,
        [Message {
            role: Role::User,
            origin: None,
            blocks: vec![ContentBlock::Text(TextBlock { text })],
        }],
    );
    true
}

#[cfg(test)]
mod tests {
    use super::{CEILING_TOKENS, plan, project, trigger_tokens};
    use bh_types::{ContentBlock, Message, Role, TextBlock};

    fn history() -> Vec<Message> {
        (0..30)
            .map(|index| Message {
                role: if index % 2 == 0 {
                    Role::User
                } else {
                    Role::Assistant
                },
                origin: None,
                blocks: vec![ContentBlock::Text(TextBlock {
                    text: if index == 0 {
                        "Keep every user requirement".into()
                    } else if index % 2 == 0 {
                        "Please continue".into()
                    } else {
                        "details ".repeat(1000)
                    },
                })],
            })
            .collect()
    }

    #[test]
    fn compaction_only_runs_under_pressure_and_keeps_the_recent_context() {
        let mut messages = history();
        assert!(plan(&messages, trigger_tokens(Some(10_000_000)), 0).is_none());
        let plan = plan(&messages, trigger_tokens(Some(20_000)), 0).unwrap();
        let count = messages.len();
        let summary = "## Decisions\nSome decisions were recorded.\n## Changes\nSome files were updated.\n## Open work\nFinish tests.\n## Evidence\nTests need rerunning.";
        assert!(project(&plan, summary, &mut messages));
        assert_eq!(messages.len(), count - plan.cut + 1);
        let ContentBlock::Text(text) = &messages[0].blocks[0] else {
            panic!()
        };
        assert!(text.text.contains("Keep every user requirement"));
    }

    #[test]
    fn incomplete_summary_never_replaces_history() {
        let mut messages = history();
        let plan = plan(&messages, trigger_tokens(Some(20_000)), 0).unwrap();
        let original = serde_json::to_string(&messages).unwrap();
        assert!(!project(&plan, "incomplete", &mut messages));
        assert_eq!(serde_json::to_string(&messages).unwrap(), original);
    }

    #[test]
    fn old_images_prevent_compaction_and_user_text_is_not_misidentified() {
        let mut messages = history();
        messages[0]
            .blocks
            .push(ContentBlock::Image(bh_types::ImageBlock {
                media_type: "image/png".into(),
                data: "image".into(),
            }));
        assert!(plan(&messages, trigger_tokens(Some(20_000)), 0).is_none());
        messages[0].blocks.pop();
        let user_text = crate::tool_text::result_text(&[(
            "not-a-call".into(),
            true,
            "keep this user request".into(),
        )]);
        messages[0].blocks = vec![ContentBlock::Text(TextBlock {
            text: user_text.clone(),
        })];
        let plan = plan(&messages, trigger_tokens(Some(20_000)), 0).unwrap();
        assert!(plan.user_requests.contains(&user_text));
    }

    #[test]
    fn the_trigger_is_four_fifths_of_a_small_window_and_never_above_the_ceiling() {
        assert_eq!(trigger_tokens(Some(100_000)), 80_000);
        assert_eq!(trigger_tokens(Some(200_000)), CEILING_TOKENS);
        assert_eq!(trigger_tokens(Some(2_000_000)), CEILING_TOKENS);
        assert_eq!(trigger_tokens(Some(u64::MAX)), CEILING_TOKENS);
        assert_eq!(trigger_tokens(None), CEILING_TOKENS);
        assert_eq!(trigger_tokens(Some(0)), 0);
    }

    #[test]
    fn a_huge_advertised_window_still_compacts_a_history_above_the_ceiling() {
        let mut messages = history();
        let big = "details ".repeat(1000);
        for message in messages.iter_mut().skip(1).step_by(2) {
            let ContentBlock::Text(text) = &mut message.blocks[0] else {
                panic!()
            };
            text.text = big.repeat(7);
        }
        let estimated = serde_json::to_string(&messages).unwrap().len() / 3;
        assert!(u64::try_from(estimated).unwrap() > CEILING_TOKENS);
        assert!(plan(&messages, trigger_tokens(Some(1_000_000)), 0).is_some());
        assert!(
            plan(&messages, trigger_tokens(Some(1_000_000)), 0)
                .unwrap()
                .cut
                > 1
        );
        let small = history();
        assert!(plan(&small, trigger_tokens(Some(1_000_000)), 0).is_none());
    }

    #[test]
    fn the_prefix_digest_ignores_result_bodies_and_reasoning_but_not_the_conversation() {
        use bh_types::{JsonText, ToolCallId, ToolResultBlock, ToolResultPart, ToolUseBlock};
        let exchange = |output: &str| {
            vec![
                Message {
                    role: Role::User,
                    origin: None,
                    blocks: vec![ContentBlock::Text(TextBlock {
                        text: "task".into(),
                    })],
                },
                Message {
                    role: Role::Assistant,
                    origin: None,
                    blocks: vec![ContentBlock::ToolUse(ToolUseBlock {
                        call_id: ToolCallId::new("c1"),
                        name: "read_file".into(),
                        arguments: JsonText::new(r#"{"path":"a"}"#.into()).unwrap(),
                        provider_item_id: None,
                    })],
                },
                Message {
                    role: Role::User,
                    origin: None,
                    blocks: vec![ContentBlock::ToolResult(ToolResultBlock {
                        call_id: ToolCallId::new("c1"),
                        content: vec![ToolResultPart::Text {
                            text: output.to_owned(),
                        }],
                        is_error: false,
                    })],
                },
                Message {
                    role: Role::User,
                    origin: None,
                    blocks: vec![ContentBlock::Text(TextBlock {
                        text: "next".into(),
                    })],
                },
            ]
        };
        let mut full = exchange(&"line\n".repeat(2000));
        let before = super::prefix_digest(&full, 3);
        crate::context_reduction::trim_history(&mut full, false);
        assert_eq!(super::prefix_digest(&full, 3), before);
        assert_eq!(super::prefix_digest(&exchange("short"), 3), before);
        full[0].blocks = vec![ContentBlock::Text(TextBlock {
            text: "another task".into(),
        })];
        assert_ne!(super::prefix_digest(&full, 3), before);
        assert_ne!(
            super::prefix_digest(&full, 2),
            super::prefix_digest(&full, 3)
        );
    }
}
