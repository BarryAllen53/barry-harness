use bh_types::{ContentBlock, Message, Role, TextBlock, ToolResultPart};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock, PoisonError},
};

const KEEP_RECENT_MESSAGES: usize = 20;
const MIN_PREFIX_BYTES: usize = 16 * 1024;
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

pub fn plan(messages: &[Message], context_tokens: u64, overhead_bytes: usize) -> Option<Plan> {
    if context_tokens == 0 || messages.len() <= KEEP_RECENT_MESSAGES {
        return None;
    }
    let all = serde_json::to_string(messages).ok()?;
    let estimated_tokens = all.len().saturating_add(overhead_bytes) / 3;
    if u64::try_from(estimated_tokens).ok()? < context_tokens.saturating_mul(4) / 5 {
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
    use super::{plan, project};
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
        assert!(plan(&messages, 10_000_000, 0).is_none());
        let plan = plan(&messages, 20_000, 0).unwrap();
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
        let plan = plan(&messages, 20_000, 0).unwrap();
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
        assert!(plan(&messages, 20_000, 0).is_none());
        messages[0].blocks.pop();
        let user_text = crate::tool_text::result_text(&[(
            "not-a-call".into(),
            true,
            "keep this user request".into(),
        )]);
        messages[0].blocks = vec![ContentBlock::Text(TextBlock {
            text: user_text.clone(),
        })];
        let plan = plan(&messages, 20_000, 0).unwrap();
        assert!(plan.user_requests.contains(&user_text));
    }
}
