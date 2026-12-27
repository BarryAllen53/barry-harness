use std::{collections::VecDeque, pin::Pin, time::Duration};

use bh_provider::{
    BlockKind, ProviderError, ProviderEvent, ProviderStream, SseDecoder, SseEvent, TimeoutPhase,
    redact_secrets,
};
use bh_types::{
    ContentBlock, JsonText, ProviderKind, ReasoningBlock, StopReason, TextBlock, ToolCallId,
    ToolUseBlock, Usage,
};
use futures_util::{Stream, StreamExt, stream};
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::SIGNATURE_SEPARATOR;

const FAR_FUTURE: Duration = Duration::from_hours(24 * 365 * 30);
const REASONING_INDEX: u32 = 0;
const TEXT_INDEX: u32 = 1;

pub(crate) fn deadline_after(budget: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(budget).unwrap_or(now + FAR_FUTURE)
}

#[derive(Clone, Copy)]
pub(crate) struct Deadlines {
    pub(crate) first_event: Instant,
    pub(crate) idle: Duration,
}

struct Pump<S> {
    chunks: Pin<Box<S>>,
    decoder: SseDecoder,
    pending: VecDeque<Result<ProviderEvent, ProviderError>>,
    cancel: CancellationToken,
    idle: Duration,
    deadline: Instant,
    received_event: bool,
    finished: bool,
    model: String,
    text: String,
    reasoning: Reasoning,
    started: bool,
    usage: Usage,
    calls: u32,
    next_index: u32,
}

#[derive(Default)]
struct Reasoning {
    text: String,
    open: bool,
}

impl Reasoning {
    fn push(&mut self, text: &str) -> String {
        let piece = if self.text.is_empty() || self.open {
            text.to_owned()
        } else {
            format!("\n\n{text}")
        };
        self.text.push_str(&piece);
        self.open = true;
        piece
    }
}

pub(crate) fn provider_events<S, B>(
    chunks: S,
    cancel: CancellationToken,
    deadlines: Deadlines,
    model: String,
) -> ProviderStream
where
    S: Stream<Item = Result<B, ProviderError>> + Send + 'static,
    B: AsRef<[u8]>,
{
    let pump = Pump {
        chunks: Box::pin(chunks),
        decoder: SseDecoder::new(),
        pending: VecDeque::new(),
        cancel,
        idle: deadlines.idle,
        deadline: deadlines.first_event,
        received_event: false,
        finished: false,
        model,
        text: String::new(),
        reasoning: Reasoning::default(),
        started: false,
        usage: Usage::default(),
        calls: 0,
        next_index: TEXT_INDEX + 1,
    };
    stream::unfold(pump, |mut pump| async move {
        let item = pump.next_item().await?;
        Some((item, pump))
    })
    .boxed()
}

impl<S, B> Pump<S>
where
    S: Stream<Item = Result<B, ProviderError>>,
    B: AsRef<[u8]>,
{
    async fn next_item(&mut self) -> Option<Result<ProviderEvent, ProviderError>> {
        loop {
            if self.finished && self.pending.is_empty() {
                return None;
            }
            if self.cancel.is_cancelled() {
                return Some(Err(ProviderError::Cancelled));
            }
            if let Some(item) = self.pending.pop_front() {
                return Some(item);
            }
            let phase = if self.received_event {
                TimeoutPhase::Idle
            } else {
                TimeoutPhase::FirstEvent
            };
            let next = tokio::select! {
                biased;
                () = self.cancel.cancelled() => return Some(Err(ProviderError::Cancelled)),
                next = tokio::time::timeout_at(self.deadline, self.chunks.next()) => next,
            };
            match next {
                Err(_) => return Some(Err(ProviderError::Timeout { phase })),
                Ok(None) => {
                    self.finished = true;
                    match self.decoder.finish() {
                        Ok(events) => self.absorb(events),
                        Err(error) => {
                            return Some(Err(ProviderError::Protocol {
                                message: error.to_string(),
                            }));
                        }
                    }
                    if !self.pending.is_empty() {
                        continue;
                    }
                    return Some(Err(ProviderError::TruncatedStream));
                }
                Ok(Some(Err(error))) => return Some(Err(error)),
                Ok(Some(Ok(chunk))) => self.consume(chunk.as_ref()),
            }
        }
    }

    fn consume(&mut self, chunk: &[u8]) {
        let events = match self.decoder.feed(chunk) {
            Ok(events) => events,
            Err(error) => {
                self.finished = true;
                self.pending.push_back(Err(ProviderError::Protocol {
                    message: error.to_string(),
                }));
                return;
            }
        };
        if events.is_empty() {
            return;
        }
        self.received_event = true;
        self.deadline = deadline_after(self.idle);
        self.absorb(events);
    }

    fn absorb(&mut self, events: Vec<SseEvent>) {
        for event in events {
            let Ok(data) = serde_json::from_str::<Value>(&event.data) else {
                self.pending.push_back(Ok(ProviderEvent::Warning {
                    code: "unreadable_chunk".to_owned(),
                    message: "the provider sent json the adapter cannot read".to_owned(),
                }));
                continue;
            };
            self.apply(&data);
        }
    }

    fn apply(&mut self, data: &Value) {
        if let Some(error) = data.get("error") {
            self.finished = true;
            let kind = error
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("error");
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
                .unwrap_or("the provider reported an error");
            self.pending.push_back(Err(ProviderError::Stream {
                kind: kind.to_owned(),
                message: redact_secrets(message),
            }));
            return;
        }
        if !self.started {
            self.started = true;
            let model = data
                .get("modelVersion")
                .and_then(Value::as_str)
                .unwrap_or(&self.model)
                .to_owned();
            self.pending.push_back(Ok(ProviderEvent::MessageStart {
                id: "gemini".to_owned(),
                model,
                usage: Usage::default(),
            }));
        }
        if let Some(usage) = data.get("usageMetadata").filter(|value| value.is_object()) {
            self.usage = usage_of(usage, self.usage);
            self.pending
                .push_back(Ok(ProviderEvent::UsageUpdate { usage: self.usage }));
        }
        if let Some(reason) = data
            .pointer("/promptFeedback/blockReason")
            .and_then(Value::as_str)
        {
            self.flush_answer();
            self.pending.push_back(Ok(ProviderEvent::MessageStop {
                stop_reason: StopReason::Refusal,
                raw_stop: Some(reason.to_owned()),
                usage: self.usage,
            }));
            self.finished = true;
            return;
        }
        let Some(candidate) = data
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|candidates| candidates.first())
        else {
            return;
        };
        if let Some(parts) = candidate
            .get("content")
            .and_then(|content| content.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                if let Some(call) = part.get("functionCall") {
                    self.push_call(call, signature_of(part));
                    continue;
                }
                let Some(text) = part.get("text").and_then(Value::as_str) else {
                    continue;
                };
                if part.get("thought").and_then(Value::as_bool) == Some(true) {
                    self.push_thought(text);
                } else {
                    self.close_reasoning();
                    self.text.push_str(text);
                    self.pending.push_back(Ok(ProviderEvent::TextDelta {
                        index: TEXT_INDEX,
                        text: text.to_owned(),
                    }));
                }
            }
        }
        let Some(reason) = candidate.get("finishReason").and_then(Value::as_str) else {
            return;
        };
        let stop_reason = if self.calls > 0 {
            StopReason::ToolUse
        } else {
            match reason {
                "MAX_TOKENS" => StopReason::MaxTokens,
                "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" => StopReason::Refusal,
                _ => StopReason::EndTurn,
            }
        };
        let usage = self.usage;
        self.flush_answer();
        self.pending.push_back(Ok(ProviderEvent::MessageStop {
            stop_reason,
            raw_stop: Some(reason.to_owned()),
            usage,
        }));
        self.finished = true;
    }

    fn push_thought(&mut self, text: &str) {
        let text = self.reasoning.push(text);
        self.pending
            .push_back(Ok(ProviderEvent::ReasoningSummaryDelta {
                index: REASONING_INDEX,
                text,
            }));
    }

    fn close_reasoning(&mut self) {
        if std::mem::take(&mut self.reasoning.open) && !self.reasoning.text.is_empty() {
            self.push_reasoning();
        }
    }

    fn flush_answer(&mut self) {
        self.close_reasoning();
        if !self.text.is_empty() {
            self.pending.push_back(Ok(ProviderEvent::BlockDone {
                index: TEXT_INDEX,
                block: ContentBlock::Text(TextBlock {
                    text: std::mem::take(&mut self.text),
                }),
            }));
        }
    }

    fn push_reasoning(&mut self) {
        let summary = self.reasoning.text.clone();
        match serde_json::value::to_raw_value(&json!({ "text": summary, "model": self.model })) {
            Ok(raw) => self.pending.push_back(Ok(ProviderEvent::BlockDone {
                index: REASONING_INDEX,
                block: ContentBlock::Reasoning(ReasoningBlock {
                    provider: ProviderKind::Gemini,
                    origin: None,
                    raw,
                    summary: Some(summary),
                }),
            })),
            Err(error) => self.pending.push_back(Err(ProviderError::Protocol {
                message: format!("the reasoning text could not be stored: {error}"),
            })),
        }
    }

    fn push_call(&mut self, call: &Value, signature: Option<&str>) {
        let Some(name) = call
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
        else {
            self.pending.push_back(Err(ProviderError::Protocol {
                message: "a function call arrived without a name".to_owned(),
            }));
            return;
        };
        self.close_reasoning();
        let call_id = ToolCallId::new(format!("gemini-call-{}", self.calls));
        self.calls += 1;
        let index = self.next_index;
        self.next_index += 1;
        self.pending.push_back(Ok(ProviderEvent::BlockStart {
            index,
            kind: BlockKind::ToolUse {
                call_id: call_id.clone(),
                name: name.to_owned(),
            },
        }));
        let arguments = match call.get("args") {
            None | Some(Value::Null) => "{}".to_owned(),
            Some(Value::Object(fields)) => Value::Object(fields.clone()).to_string(),
            Some(other) => {
                self.pending
                    .push_back(Err(ProviderError::MalformedToolArguments {
                        call_id,
                        raw: other.to_string(),
                    }));
                return;
            }
        };
        let Ok(arguments) = JsonText::new(arguments) else {
            return;
        };
        self.pending.push_back(Ok(ProviderEvent::BlockDone {
            index,
            block: ContentBlock::ToolUse(ToolUseBlock {
                call_id,
                name: name.to_owned(),
                arguments,
                provider_item_id: signature
                    .map(|signature| format!("{}{SIGNATURE_SEPARATOR}{signature}", self.model)),
            }),
        }));
    }
}

fn signature_of(part: &Value) -> Option<&str> {
    part.get("thoughtSignature")
        .or_else(|| part.get("thought_signature"))
        .and_then(Value::as_str)
        .filter(|signature| !signature.is_empty())
}

fn usage_of(usage: &Value, previous: Usage) -> Usage {
    let number = |key: &str| usage.get(key).and_then(Value::as_u64);
    let read = number("cachedContentTokenCount").unwrap_or(previous.cache_read_tokens);
    let total = number("promptTokenCount").unwrap_or_else(|| previous.total_input().max(read));
    Usage {
        input_tokens: total.saturating_sub(read),
        output_tokens: number("candidatesTokenCount").unwrap_or(previous.output_tokens),
        cache_read_tokens: read.min(total),
        reasoning_tokens: number("thoughtsTokenCount").unwrap_or(previous.reasoning_tokens),
        ..Usage::default()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bh_types::ToolUseBlock;
    use futures_util::StreamExt;
    use serde_json::json;

    use super::*;

    #[test]
    fn cached_tokens_are_not_counted_twice_in_the_input() {
        let usage = usage_of(
            &json!({
                "promptTokenCount": 100,
                "cachedContentTokenCount": 60,
                "candidatesTokenCount": 5,
            }),
            Usage::default(),
        );
        assert_eq!(usage.input_tokens, 40);
        assert_eq!(usage.cache_read_tokens, 60);
        assert_eq!(usage.total_input(), 100);
    }

    #[tokio::test]
    async fn partial_final_usage_retains_the_cached_prompt() {
        let first = json!({"usageMetadata":{"promptTokenCount":100,"cachedContentTokenCount":75}});
        let mut last = answer(&json!([{"text":"ok"}]), "STOP");
        last["usageMetadata"] = json!({"candidatesTokenCount":3});
        let items = events(vec![sse(&first), sse(&last)]).await;
        let Some(Ok(ProviderEvent::MessageStop { usage, .. })) = items.last() else {
            panic!("missing stop event")
        };
        assert_eq!(usage.total_input(), 100);
        assert_eq!(usage.cache_read_tokens, 75);
        assert_eq!(usage.output_tokens, 3);
    }

    fn sse(data: &Value) -> String {
        format!("data: {data}\n\n")
    }

    fn answer(parts: &Value, finish: &str) -> Value {
        json!({
            "candidates": [{
                "content": {"role": "model", "parts": parts},
                "finishReason": finish,
            }],
            "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 5},
        })
    }

    async fn events(chunks: Vec<String>) -> Vec<Result<ProviderEvent, ProviderError>> {
        let chunks: Vec<Result<Vec<u8>, ProviderError>> = chunks
            .into_iter()
            .map(|chunk| Ok(chunk.into_bytes()))
            .collect();
        let mut stream = provider_events(
            stream::iter(chunks),
            CancellationToken::new(),
            Deadlines {
                first_event: deadline_after(Duration::from_secs(10)),
                idle: Duration::from_secs(10),
            },
            "gemini-2.5-pro".to_owned(),
        );
        let mut items = Vec::new();
        while let Some(item) = stream.next().await {
            items.push(item);
        }
        items
    }

    fn calls(items: &[Result<ProviderEvent, ProviderError>]) -> Vec<(u32, ToolUseBlock)> {
        items
            .iter()
            .filter_map(|item| match item {
                Ok(ProviderEvent::BlockDone {
                    index,
                    block: ContentBlock::ToolUse(call),
                }) => Some((*index, call.clone())),
                _ => None,
            })
            .collect()
    }

    fn stop_reason(items: &[Result<ProviderEvent, ProviderError>]) -> Option<StopReason> {
        items.iter().find_map(|item| match item {
            Ok(ProviderEvent::MessageStop { stop_reason, .. }) => Some(*stop_reason),
            _ => None,
        })
    }

    #[tokio::test]
    async fn a_function_call_becomes_a_tool_use_block_and_stops_as_a_tool_use() {
        let items = events(vec![sse(&answer(
            &json!([{"functionCall": {"name": "read_file", "args": {"path": "a.txt"}}}]),
            "STOP",
        ))])
        .await;
        let calls = calls(&items);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, TEXT_INDEX + 1);
        assert_eq!(calls[0].1.call_id.as_str(), "gemini-call-0");
        assert_eq!(calls[0].1.name, "read_file");
        assert_eq!(calls[0].1.arguments.as_str(), r#"{"path":"a.txt"}"#);
        assert_eq!(stop_reason(&items), Some(StopReason::ToolUse));
        assert!(
            !items.iter().any(|item| matches!(
                item,
                Ok(ProviderEvent::BlockDone {
                    block: ContentBlock::Text(_),
                    ..
                })
            )),
            "a call-only answer carries no empty text block"
        );
    }

    #[tokio::test]
    async fn text_before_a_call_keeps_its_block_and_the_call_comes_after_it() {
        let items = events(vec![sse(&answer(
            &json!([
                {"text": "Reading the file."},
                {"functionCall": {"name": "read_file", "args": {"path": "a.txt"}}},
            ]),
            "STOP",
        ))])
        .await;
        assert!(items.iter().any(|item| matches!(
            item,
            Ok(ProviderEvent::BlockDone {
                index,
                block: ContentBlock::Text(text),
            }) if *index == TEXT_INDEX && text.text == "Reading the file."
        )));
        let calls = calls(&items);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, TEXT_INDEX + 1);
        assert_eq!(stop_reason(&items), Some(StopReason::ToolUse));
    }

    #[tokio::test]
    async fn two_calls_in_one_answer_get_distinct_ids_and_indexes() {
        let items = events(vec![sse(&answer(
            &json!([
                {"functionCall": {"name": "read_file", "args": {"path": "a.txt"}}},
                {"functionCall": {"name": "list_dir", "args": {"path": "."}}},
            ]),
            "STOP",
        ))])
        .await;
        let calls = calls(&items);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].1.call_id.as_str(), "gemini-call-0");
        assert_eq!(calls[1].1.call_id.as_str(), "gemini-call-1");
        assert_eq!(calls[0].0 + 1, calls[1].0);
        assert_eq!(stop_reason(&items), Some(StopReason::ToolUse));
    }

    #[tokio::test]
    async fn a_call_without_arguments_becomes_an_empty_object() {
        let items = events(vec![sse(&answer(
            &json!([{"functionCall": {"name": "list_dir"}}]),
            "STOP",
        ))])
        .await;
        let calls = calls(&items);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1.arguments.as_str(), "{}");
    }

    #[tokio::test]
    async fn arguments_that_are_not_an_object_fail_the_call_without_dropping_the_stop() {
        let items = events(vec![sse(&answer(
            &json!([{"functionCall": {"name": "read_file", "args": "a.txt"}}]),
            "STOP",
        ))])
        .await;
        assert!(items.iter().any(|item| matches!(
            item,
            Err(ProviderError::MalformedToolArguments { call_id, .. })
                if call_id.as_str() == "gemini-call-0"
        )));
        assert_eq!(calls(&items).len(), 0);
        assert_eq!(stop_reason(&items), Some(StopReason::ToolUse));
    }

    #[tokio::test]
    async fn a_call_without_a_name_fails_the_stream() {
        let items = events(vec![sse(&answer(
            &json!([{"functionCall": {"args": {"path": "a.txt"}}}]),
            "STOP",
        ))])
        .await;
        assert!(
            items
                .iter()
                .any(|item| matches!(item, Err(ProviderError::Protocol { .. })))
        );
    }

    #[tokio::test]
    async fn a_thought_signature_is_stored_with_the_model_that_made_it() {
        let items = events(vec![sse(&answer(
            &json!([{
                "functionCall": {"name": "read_file", "args": {}},
                "thoughtSignature": "opaque-signature",
            }]),
            "STOP",
        ))])
        .await;
        let calls = calls(&items);
        let expected = format!("gemini-2.5-pro{SIGNATURE_SEPARATOR}opaque-signature");
        assert_eq!(
            calls[0].1.provider_item_id.as_deref(),
            Some(expected.as_str())
        );
    }

    #[tokio::test]
    async fn a_thought_before_a_call_stays_in_the_reasoning_pane() {
        let items = events(vec![sse(&answer(
            &json!([
                {"text": "I should read the file first.", "thought": true},
                {"functionCall": {"name": "read_file", "args": {"path": "a.txt"}}},
            ]),
            "STOP",
        ))])
        .await;
        assert!(items.iter().any(|item| matches!(
            item,
            Ok(ProviderEvent::ReasoningSummaryDelta { index, text })
                if *index == REASONING_INDEX && text.contains("read the file")
        )));
        assert_eq!(calls(&items).len(), 1);
        assert!(
            !items
                .iter()
                .any(|item| matches!(item, Ok(ProviderEvent::TextDelta { .. }))),
            "a thought is not answer text"
        );
        assert_eq!(stop_reason(&items), Some(StopReason::ToolUse));
    }

    #[tokio::test]
    async fn a_thought_only_answer_keeps_its_reasoning_block() {
        let items = events(vec![sse(&answer(
            &json!([{"text": "Nothing to add.", "thought": true}]),
            "STOP",
        ))])
        .await;
        let kept = items.iter().find_map(|item| match item {
            Ok(ProviderEvent::BlockDone {
                index,
                block: ContentBlock::Reasoning(block),
            }) => Some((*index, block.summary.clone())),
            _ => None,
        });
        assert_eq!(
            kept,
            Some((REASONING_INDEX, Some("Nothing to add.".to_owned())))
        );
        assert_eq!(stop_reason(&items), Some(StopReason::EndTurn));
    }

    #[tokio::test]
    async fn a_stream_error_object_ends_the_stream_with_its_message() {
        let items = events(vec![sse(&json!({
            "error": {"code": 400, "status": "INVALID_ARGUMENT", "message": "the request is bad"}
        }))])
        .await;
        assert!(matches!(
            items.first(),
            Some(Err(ProviderError::Stream { kind, message }))
                if kind == "INVALID_ARGUMENT" && message == "the request is bad"
        ));
        assert_eq!(items.len(), 1);
    }

    #[tokio::test]
    async fn a_text_answer_still_maps_its_finish_reason() {
        let refused = events(vec![sse(&answer(
            &json!([{"text": "I cannot help with that."}]),
            "SAFETY",
        ))])
        .await;
        assert_eq!(stop_reason(&refused), Some(StopReason::Refusal));
        let limited = events(vec![sse(&answer(
            &json!([{"text": "Long."}]),
            "MAX_TOKENS",
        ))])
        .await;
        assert_eq!(stop_reason(&limited), Some(StopReason::MaxTokens));
    }
    fn done_indexes(items: &[Result<ProviderEvent, ProviderError>]) -> Vec<u32> {
        items
            .iter()
            .filter_map(|item| match item {
                Ok(ProviderEvent::BlockDone { index, .. }) => Some(*index),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn reasoning_closes_when_the_answer_text_begins_not_at_the_finish() {
        let items = events(vec![
            sse(
                &json!({"candidates": [{"content": {"role": "model", "parts": [
                    {"text": "step one ", "thought": true},
                    {"text": "step two", "thought": true},
                ]}}]}),
            ),
            sse(
                &json!({"candidates": [{"content": {"role": "model", "parts": [
                    {"text": "answer"},
                ]}}]}),
            ),
            sse(&answer(&json!([{"text": " more"}]), "STOP")),
        ])
        .await;
        let first_text = items
            .iter()
            .position(|item| matches!(item, Ok(ProviderEvent::TextDelta { .. })))
            .unwrap();
        let reasoning_done = items
            .iter()
            .position(|item| {
                matches!(
                    item,
                    Ok(ProviderEvent::BlockDone {
                        block: ContentBlock::Reasoning(_),
                        ..
                    })
                )
            })
            .unwrap();
        assert!(reasoning_done < first_text);
        assert_eq!(done_indexes(&items), [REASONING_INDEX, TEXT_INDEX]);
        assert!(items.iter().any(|item| matches!(
            item,
            Ok(ProviderEvent::BlockDone {
                block: ContentBlock::Text(text),
                ..
            }) if text.text == "answer more"
        )));
    }

    #[tokio::test]
    async fn reasoning_closes_before_a_function_call_is_emitted() {
        let items = events(vec![
            sse(
                &json!({"candidates": [{"content": {"role": "model", "parts": [
                    {"text": "plan", "thought": true},
                ]}}]}),
            ),
            sse(&answer(
                &json!([{"functionCall": {"name": "read_file", "args": {}}}]),
                "STOP",
            )),
        ])
        .await;
        assert_eq!(done_indexes(&items), [REASONING_INDEX, TEXT_INDEX + 1]);
        assert_eq!(stop_reason(&items), Some(StopReason::ToolUse));
    }

    #[tokio::test]
    async fn thinking_after_the_answer_started_is_closed_again_with_everything_so_far() {
        let items = events(vec![
            sse(
                &json!({"candidates": [{"content": {"role": "model", "parts": [
                    {"text": "first", "thought": true},
                    {"text": "answer"},
                    {"text": "second", "thought": true},
                ]}}]}),
            ),
            sse(&answer(&json!([{"text": " more"}]), "STOP")),
        ])
        .await;
        let summaries: Vec<Option<String>> = items
            .iter()
            .filter_map(|item| match item {
                Ok(ProviderEvent::BlockDone {
                    block: ContentBlock::Reasoning(block),
                    ..
                }) => Some(block.summary.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            summaries,
            [Some("first".to_owned()), Some("first\n\nsecond".to_owned())]
        );
        let streamed: String = items
            .iter()
            .filter_map(|item| match item {
                Ok(ProviderEvent::ReasoningSummaryDelta { text, .. }) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(streamed, "first\n\nsecond");
    }
}
