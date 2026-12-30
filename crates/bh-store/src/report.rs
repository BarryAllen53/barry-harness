use std::{
    borrow::Borrow,
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use bh_types::ContentBlock;
use serde::{Deserialize, Serialize};

use crate::{Session, StoredMessage, is_tool_result};

const DAY_SECS: i64 = 86_400;
const DAYS_SHOWN: i64 = 14;
const WEEKS_SHOWN: i64 = 8;
const TOP_CONVERSATIONS: usize = 5;
const TOP_TOOLS: usize = 10;
const SNIPPET_BEFORE: usize = 30;
const SNIPPET_CHARS: usize = 140;
const TOOL_TEXT_PREFIX: &str = "Tool results follow.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: String,
    pub snippet: String,
    pub matches: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    pub conversations: usize,
    pub messages: usize,
    pub answers: usize,
    pub tool_calls: usize,
    pub working_secs: i64,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub requests: u64,
    #[serde(default)]
    pub cost_micros: u64,
    #[serde(default)]
    pub priced: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveDay {
    pub day: i64,
    pub messages: usize,
    pub working_secs: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeekSpend {
    pub monday: i64,
    pub cost_micros: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationCost {
    pub id: String,
    pub title: String,
    pub cost_micros: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationTokens {
    pub id: String,
    pub title: String,
    pub tokens: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCount {
    pub name: String,
    pub count: usize,
    #[serde(default)]
    pub failed: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolUse {
    pub name: String,
    pub action: Option<String>,
    pub calls: usize,
    pub failed: usize,
    pub last: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    pub all: Tally,
    pub current: Option<Tally>,
    #[serde(default)]
    pub last_day_micros: u64,
    #[serde(default)]
    pub weeks: Vec<WeekSpend>,
    #[serde(default)]
    pub costly: Vec<ConversationCost>,
    pub days: Vec<ActiveDay>,
    pub top: Vec<ConversationTokens>,
    pub tools: Vec<ToolCount>,
    #[serde(default)]
    pub unused_tools: Vec<String>,
}

#[must_use]
pub fn is_prompt(message: &StoredMessage) -> bool {
    message.role == "user"
        && !is_tool_result(message)
        && !message.text.starts_with(TOOL_TEXT_PREFIX)
}

pub(crate) fn turns<M: Borrow<StoredMessage>>(messages: &[M]) -> Vec<(i64, i64)> {
    let mut turns: Vec<(i64, i64)> = Vec::new();
    let mut started = None;
    for message in messages {
        let message = message.borrow();
        if is_prompt(message) {
            started = message.at;
            if let Some(at) = started {
                turns.push((at, at));
            }
        } else if let (Some(_), Some(at), Some(turn)) = (started, message.at, turns.last_mut()) {
            turn.1 = turn.1.max(at);
        }
    }
    turns
}

fn tally(entry: &Session) -> Tally {
    let mut tally = Tally {
        conversations: 1,
        working_secs: turns(&entry.messages)
            .iter()
            .map(|(start, end)| end - start)
            .sum(),
        ..Tally::default()
    };
    for message in &entry.messages {
        if is_prompt(message) {
            tally.messages += 1;
        } else if message.role == "assistant" && !message.text.trim().is_empty() {
            tally.answers += 1;
        }
        tally.tool_calls += tool_names(message).count();
    }
    if let Some(totals) = entry.totals {
        tally.input_tokens = totals.usage.total_input();
        tally.cached_tokens = totals.usage.cache_read_tokens;
        tally.output_tokens = totals.usage.output_tokens;
        tally.requests = totals.requests;
        tally.cost_micros = totals.cost_micros;
        tally.priced = totals.priced;
    }
    tally
}

fn tool_names(message: &StoredMessage) -> impl Iterator<Item = &str> {
    message
        .blocks
        .iter()
        .flatten()
        .filter_map(|block| match block {
            ContentBlock::ToolUse(call) => Some(call.name.as_str()),
            _ => None,
        })
}

pub(crate) fn tool_usage(sessions: &[Arc<Session>], since: Option<i64>) -> Vec<ToolUse> {
    let mut uses: BTreeMap<(String, Option<String>), ToolUse> = BTreeMap::new();
    for entry in sessions.iter().filter(|entry| entry.deleted_at.is_none()) {
        let mut open = HashMap::new();
        for message in &entry.messages {
            if since.is_some_and(|since| message.at.is_none_or(|at| at < since)) {
                continue;
            }
            for block in message.blocks.iter().flatten() {
                match block {
                    ContentBlock::ToolUse(call) => {
                        let action =
                            serde_json::from_str::<serde_json::Value>(call.arguments.as_str())
                                .ok()
                                .and_then(|args| args["action"].as_str().map(str::to_owned));
                        let key = (call.name.clone(), action);
                        let found = uses.entry(key.clone()).or_insert_with(|| ToolUse {
                            name: key.0.clone(),
                            action: key.1.clone(),
                            ..ToolUse::default()
                        });
                        found.calls += 1;
                        found.last = found.last.max(message.at);
                        open.insert(call.call_id.clone(), key);
                    }
                    ContentBlock::ToolResult(result) if result.is_error => {
                        if let Some(found) = open
                            .remove(&result.call_id)
                            .and_then(|key| uses.get_mut(&key))
                        {
                            found.failed += 1;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let mut uses: Vec<ToolUse> = uses.into_values().collect();
    uses.sort_by_key(|entry| std::cmp::Reverse(entry.calls));
    uses
}

fn add(total: &mut Tally, part: Tally) {
    total.conversations += part.conversations;
    total.messages += part.messages;
    total.answers += part.answers;
    total.tool_calls += part.tool_calls;
    total.working_secs += part.working_secs;
    total.input_tokens = total.input_tokens.saturating_add(part.input_tokens);
    total.cached_tokens = total.cached_tokens.saturating_add(part.cached_tokens);
    total.output_tokens = total.output_tokens.saturating_add(part.output_tokens);
    total.requests = total.requests.saturating_add(part.requests);
    total.cost_micros = total.cost_micros.saturating_add(part.cost_micros);
    total.priced = total.priced.saturating_add(part.priced);
}

pub(crate) fn weeks(spent: &BTreeMap<i64, u64>, now: i64, offset_minutes: i64) -> Vec<WeekSpend> {
    let monday = |at: i64| {
        let day = (at - offset_minutes * 60).div_euclid(DAY_SECS);
        day - (day + 3).rem_euclid(7)
    };
    let current = monday(now);
    (0..WEEKS_SHOWN)
        .rev()
        .map(|back| {
            let start = current - back * 7;
            WeekSpend {
                monday: start,
                cost_micros: spent
                    .iter()
                    .filter(|(hour, _)| monday(**hour * 3_600) == start)
                    .fold(0, |sum, (_, cost)| sum.saturating_add(*cost)),
            }
        })
        .collect()
}

pub(crate) fn activity(
    sessions: &[Arc<Session>],
    current: Option<&str>,
    now: i64,
    offset_minutes: i64,
) -> Activity {
    let local_day = |at: i64| (at - offset_minutes * 60).div_euclid(DAY_SECS);
    let today = local_day(now);
    let mut days: BTreeMap<i64, ActiveDay> = (today - DAYS_SHOWN + 1..=today)
        .map(|day| {
            (
                day,
                ActiveDay {
                    day,
                    messages: 0,
                    working_secs: 0,
                },
            )
        })
        .collect();
    let mut report = Activity::default();
    for entry in sessions.iter().filter(|entry| entry.deleted_at.is_none()) {
        if entry.messages.is_empty() {
            continue;
        }
        let part = tally(entry);
        add(&mut report.all, part);
        if current == Some(entry.id.as_str()) {
            report.current = Some(part);
        }
        for (start, end) in turns(&entry.messages) {
            if let Some(day) = days.get_mut(&local_day(start)) {
                day.messages += 1;
                day.working_secs += end - start;
            }
        }
        let tokens = part.input_tokens.saturating_add(part.output_tokens);
        if part.cost_micros > 0 {
            report.costly.push(ConversationCost {
                id: entry.id.clone(),
                title: entry.title.clone(),
                cost_micros: part.cost_micros,
            });
        }
        if tokens > 0 {
            report.top.push(ConversationTokens {
                id: entry.id.clone(),
                title: entry.title.clone(),
                tokens,
            });
        }
    }
    report
        .top
        .sort_by_key(|entry| std::cmp::Reverse(entry.tokens));
    report.top.truncate(TOP_CONVERSATIONS);
    report
        .costly
        .sort_by_key(|entry| std::cmp::Reverse(entry.cost_micros));
    report.costly.truncate(TOP_CONVERSATIONS);
    let mut counts: BTreeMap<String, ToolCount> = BTreeMap::new();
    for used in tool_usage(sessions, None) {
        let entry = counts
            .entry(used.name.clone())
            .or_insert_with(|| ToolCount {
                name: used.name,
                count: 0,
                failed: 0,
            });
        entry.count += used.calls;
        entry.failed += used.failed;
    }
    report.tools = counts.into_values().collect();
    report.tools.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then_with(|| left.name.cmp(&right.name))
    });
    report.tools.truncate(TOP_TOOLS);
    report.days = days.into_values().collect();
    report
}

fn snippet(text: &str, lowered: &str, at: usize) -> String {
    let position = lowered[..at].chars().count();
    let start = position.saturating_sub(SNIPPET_BEFORE);
    let mut chars = text.chars().skip(start);
    let body: String = chars.by_ref().take(SNIPPET_CHARS).collect();
    let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let before = if start > 0 { "\u{2026}" } else { "" };
    let after = if chars.next().is_some() {
        "\u{2026}"
    } else {
        ""
    };
    format!("{before}{body}{after}")
}

pub(crate) fn search(sessions: &[Arc<Session>], query: &str, limit: usize) -> Vec<SearchHit> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(i64, SearchHit)> = Vec::new();
    for entry in sessions.iter().filter(|entry| entry.deleted_at.is_none()) {
        let mut first = None;
        let mut matches = 0;
        for message in &entry.messages {
            if message.text.starts_with(TOOL_TEXT_PREFIX) {
                continue;
            }
            let lowered = message.text.to_lowercase();
            if let Some(at) = lowered.find(&needle) {
                matches += 1;
                if first.is_none() {
                    first = Some(snippet(&message.text, &lowered, at));
                }
            }
        }
        if let Some(snippet) = first {
            found.push((
                entry.updated_at,
                SearchHit {
                    id: entry.id.clone(),
                    snippet,
                    matches,
                },
            ));
        }
    }
    found.sort_by_key(|(updated, _)| std::cmp::Reverse(*updated));
    found.truncate(limit);
    found.into_iter().map(|(_, hit)| hit).collect()
}

#[cfg(test)]
mod tests {
    use bh_types::{ContentBlock, JsonText, ToolCallId, ToolUseBlock};

    use super::turns;
    use crate::{SessionFlag, Store, StoredMessage};

    #[test]
    fn spending_is_grouped_by_local_weeks_that_start_on_monday() {
        let monday = 20_451;
        let hour = |day: i64, hour: i64| day * 24 + hour;
        let spent = [
            (hour(monday, 1), 5),
            (hour(monday + 6, 23), 7),
            (hour(monday - 1, 23), 11),
            (hour(monday - 70, 0), 13),
        ]
        .into();
        let found = super::weeks(&spent, hour(monday + 2, 0) * 3_600, 0);
        assert_eq!(found.len(), 8);
        assert_eq!((found[7].monday, found[7].cost_micros), (monday, 12));
        assert_eq!((found[6].monday, found[6].cost_micros), (monday - 7, 11));
        assert_eq!(found[0].cost_micros, 0);
        let ahead = super::weeks(&spent, hour(monday + 2, 0) * 3_600, -180);
        assert_eq!(ahead[7].cost_micros, 16);
        assert_eq!(ahead[6].cost_micros, 0);
    }

    fn message(role: &str, text: &str, at: Option<i64>) -> StoredMessage {
        StoredMessage {
            role: role.to_owned(),
            text: text.to_owned(),
            blocks: None,
            at,
        }
    }

    fn store() -> Store {
        Store::open(&crate::tests::scratch()).unwrap()
    }

    #[test]
    fn a_turn_runs_from_the_prompt_to_the_last_answer() {
        let messages = [
            message("user", "old", None),
            message("assistant", "old answer", None),
            message("user", "go", Some(100)),
            message("assistant", "working", Some(130)),
            message("user", "Tool results follow. Data", Some(150)),
            message("assistant", "done", Some(190)),
            message("user", "again", Some(500)),
        ];
        assert_eq!(turns(&messages), [(100, 190), (500, 500)]);
    }

    #[test]
    fn activity_counts_messages_tools_and_time_per_day() {
        let store = store();
        let mut call = message("assistant", "Reading", Some(1_000_060));
        call.blocks = Some(vec![ContentBlock::ToolUse(ToolUseBlock {
            call_id: ToolCallId::new("c".to_owned()),
            name: "read_file".to_owned(),
            arguments: JsonText::new("{}".to_owned()).unwrap(),
            provider_item_id: None,
        })]);
        let id = store
            .import_session("One", vec![message("user", "go", Some(1_000_000)), call])
            .unwrap();
        store
            .add_usage(
                &id,
                bh_types::Usage {
                    input_tokens: 10,
                    cache_read_tokens: 90,
                    output_tokens: 5,
                    ..bh_types::Usage::default()
                },
                None,
            )
            .unwrap();
        let data = store.lock();
        let report = super::activity(&data.sessions, Some(&id), 1_000_100, 0);
        let all = report.all;
        assert_eq!(
            (all.messages, all.answers, all.tool_calls, all.working_secs),
            (1, 1, 1, 60)
        );
        assert_eq!((all.input_tokens, all.cached_tokens), (100, 90));
        assert_eq!(report.current, Some(all));
        assert_eq!(report.days.len(), 14);
        let today = report.days.last().unwrap();
        assert_eq!((today.day, today.messages, today.working_secs), (11, 1, 60));
        assert_eq!(report.top[0].tokens, 105);
        assert_eq!(report.tools[0].name, "read_file");
    }

    #[test]
    fn tool_use_is_counted_per_action_with_its_failures() {
        let store = store();
        let call = |id: &str, name: &str, args: &str, at: i64| {
            let mut found = message("assistant", "", Some(at));
            found.blocks = Some(vec![ContentBlock::ToolUse(ToolUseBlock {
                call_id: ToolCallId::new(id.to_owned()),
                name: name.to_owned(),
                arguments: JsonText::new(args.to_owned()).unwrap(),
                provider_item_id: None,
            })]);
            found
        };
        let mut failed = message("user", "", Some(21));
        failed.blocks = Some(vec![ContentBlock::ToolResult(bh_types::ToolResultBlock {
            call_id: ToolCallId::new("b".to_owned()),
            content: Vec::new(),
            is_error: true,
        })]);
        store
            .import_session(
                "One",
                vec![
                    call("a", "database", r#"{"action":"sqlite_query"}"#, 10),
                    call("b", "database", r#"{"action":"sqlite_query"}"#, 20),
                    failed,
                    call("c", "grep", "{}", 30),
                ],
            )
            .unwrap();
        let uses = store.tool_usage(None);
        assert_eq!(uses.len(), 2);
        assert_eq!(uses[0].action.as_deref(), Some("sqlite_query"));
        assert_eq!(
            (uses[0].calls, uses[0].failed, uses[0].last),
            (2, 1, Some(20))
        );
        assert_eq!(store.tool_usage(Some(25)).len(), 1);
    }

    #[test]
    fn search_reads_messages_and_shows_where_the_words_are() {
        let store = store();
        let long = format!(
            "{} The Parser fails here. {}",
            "a ".repeat(60),
            "b ".repeat(200)
        );
        let id = store
            .import_session(
                "One",
                vec![
                    message("user", &long, None),
                    message("assistant", "parser fixed", None),
                ],
            )
            .unwrap();
        store
            .import_session(
                "Two",
                vec![message("user", "Tool results follow. parser", None)],
            )
            .unwrap();
        let hits = store.search("  PARSER ", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].id.as_str(), hits[0].matches), (id.as_str(), 2));
        assert!(hits[0].snippet.contains("The Parser fails here."));
        assert!(hits[0].snippet.starts_with('\u{2026}') && hits[0].snippet.ends_with('\u{2026}'));
        assert_eq!(store.search(" ", 10), []);
        store.delete(&id).unwrap();
        assert_eq!(store.search("parser", 10), []);
    }

    #[test]
    fn a_new_message_takes_a_conversation_out_of_the_archive_but_keeps_the_pin() {
        let store = store();
        store.create_session("one", "One", None).unwrap();
        store.set_flag("one", SessionFlag::Pinned, true).unwrap();
        store.set_flag("one", SessionFlag::Archived, true).unwrap();
        let summary = store.list(10).unwrap().remove(0);
        assert!(summary.pinned && summary.archived);
        store
            .append_message("one", "One", "user", "hi", None)
            .unwrap();
        let summary = store.list(10).unwrap().remove(0);
        assert!(summary.pinned && !summary.archived);
        assert!(store.messages("one").unwrap()[0].at.is_some());
        assert!(
            store
                .set_flag("missing", SessionFlag::Pinned, true)
                .is_err()
        );
    }
}
