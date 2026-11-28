use bh_provider::{BlockKind, ProviderError, ProviderEvent, SseEvent};
use bh_types::{ContentBlock, ProviderKind, ReasoningBlock, StopReason, TextBlock, Usage};
use serde_json::{Value, json};

use crate::stream::{Decode, Item};

const REASONING_INDEX: u32 = 0;
const TEXT_INDEX: u32 = 1;
const DONE_MARKER: &str = "[DONE]";

pub(crate) struct ChatDecoder {
    model: String,
    reasoning_fields: Vec<String>,
    kind: ProviderKind,
    origin: Option<String>,
    started: bool,
    text: Option<String>,
    reasoning: Option<(String, String)>,
    finish_reason: Option<String>,
    usage: Usage,
    completed: bool,
}

impl ChatDecoder {
    pub(crate) fn new(
        model: String,
        reasoning_fields: Vec<String>,
        kind: ProviderKind,
        origin: Option<String>,
    ) -> Self {
        Self {
            model,
            reasoning_fields,
            kind,
            origin,
            started: false,
            text: None,
            reasoning: None,
            finish_reason: None,
            usage: Usage::default(),
            completed: false,
        }
    }

    fn apply(&mut self, data: &Value, out: &mut Vec<Item>) {
        if let Some(error) = data.get("error").filter(|error| !error.is_null()) {
            self.completed = true;
            out.push(Err(stream_error(error)));
            return;
        }
        if !self.started {
            self.started = true;
            out.push(Ok(ProviderEvent::MessageStart {
                id: string(data, "id").unwrap_or_default().to_owned(),
                model: string(data, "model").unwrap_or(&self.model).to_owned(),
                usage: Usage::default(),
            }));
        }
        if let Some(usage) = data.get("usage").filter(|usage| usage.is_object()) {
            self.usage = usage_of(usage);
            out.push(Ok(ProviderEvent::UsageUpdate { usage: self.usage }));
        }
        let Some(choice) = data
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
        else {
            return;
        };
        if let Some(delta) = choice.get("delta") {
            self.apply_reasoning(delta, out);
            self.apply_text(delta, out);
        }
        if let Some(reason) = string(choice, "finish_reason") {
            self.finish_reason = Some(reason.to_owned());
        }
    }

    fn apply_reasoning(&mut self, delta: &Value, out: &mut Vec<Item>) {
        let Some((field, fragment)) = self.reasoning_fields.iter().find_map(|field| {
            string(delta, field)
                .filter(|fragment| !fragment.is_empty())
                .map(|fragment| (field, fragment))
        }) else {
            return;
        };
        let (_, reasoning) = self.reasoning.get_or_insert_with(|| {
            out.push(Ok(ProviderEvent::BlockStart {
                index: REASONING_INDEX,
                kind: BlockKind::Reasoning,
            }));
            (field.clone(), String::new())
        });
        reasoning.push_str(fragment);
        out.push(Ok(ProviderEvent::ReasoningSummaryDelta {
            index: REASONING_INDEX,
            text: fragment.to_owned(),
        }));
    }

    fn apply_text(&mut self, delta: &Value, out: &mut Vec<Item>) {
        let Some(fragment) = string(delta, "content").filter(|fragment| !fragment.is_empty())
        else {
            return;
        };
        let text = self.text.get_or_insert_with(|| {
            out.push(Ok(ProviderEvent::BlockStart {
                index: TEXT_INDEX,
                kind: BlockKind::Text,
            }));
            String::new()
        });
        text.push_str(fragment);
        out.push(Ok(ProviderEvent::TextDelta {
            index: TEXT_INDEX,
            text: fragment.to_owned(),
        }));
    }

    fn complete(&mut self) -> Vec<Item> {
        if self.completed {
            return Vec::new();
        }
        self.completed = true;
        let mut out = Vec::new();
        if let Some((field, reasoning)) = self.reasoning.take() {
            out.push(self.reasoning_block(&field, reasoning));
        }
        if let Some(text) = self.text.take() {
            out.push(Ok(ProviderEvent::BlockDone {
                index: TEXT_INDEX,
                block: ContentBlock::Text(TextBlock { text }),
            }));
        }
        let stop_reason = self
            .finish_reason
            .as_deref()
            .map_or(StopReason::EndTurn, stop_reason);
        out.push(Ok(ProviderEvent::MessageStop {
            stop_reason,
            raw_stop: self.finish_reason.take(),
            usage: self.usage,
        }));
        out
    }

    fn reasoning_block(&self, field: &str, reasoning: String) -> Item {
        let raw = serde_json::value::to_raw_value(&json!({ "field": field, "text": reasoning }))
            .map_err(|error| ProviderError::Protocol {
                message: format!("the reasoning text could not be stored: {error}"),
            })?;
        Ok(ProviderEvent::BlockDone {
            index: REASONING_INDEX,
            block: ContentBlock::Reasoning(ReasoningBlock {
                provider: self.kind,
                origin: self.origin.clone(),
                raw,
                summary: Some(reasoning),
            }),
        })
    }
}

impl Decode for ChatDecoder {
    fn decode(&mut self, event: &SseEvent) -> Vec<Item> {
        if self.completed {
            return Vec::new();
        }
        if event.data.trim() == DONE_MARKER {
            let items = self.end_of_stream();
            self.completed = true;
            return items;
        }
        let Ok(data) = serde_json::from_str::<Value>(&event.data) else {
            return vec![Ok(ProviderEvent::Warning {
                code: "unreadable_chunk".to_owned(),
                message: "the provider sent json the adapter cannot read".to_owned(),
            })];
        };
        let mut out = Vec::new();
        self.apply(&data, &mut out);
        out
    }

    fn end_of_stream(&mut self) -> Vec<Item> {
        if self.finish_reason.is_some() {
            self.complete()
        } else {
            Vec::new()
        }
    }
}

fn stream_error(error: &Value) -> ProviderError {
    let kind = string(error, "type")
        .or_else(|| string(error, "code"))
        .map_or_else(
            || {
                error
                    .get("code")
                    .and_then(Value::as_u64)
                    .map_or_else(|| "error".to_owned(), |code| code.to_string())
            },
            str::to_owned,
        );
    let message = string(error, "message")
        .or_else(|| error.as_str())
        .unwrap_or("the provider reported an error mid-stream");
    ProviderError::Stream {
        kind,
        message: message.to_owned(),
    }
}

fn stop_reason(reason: &str) -> StopReason {
    match reason {
        "stop" => StopReason::EndTurn,
        "length" => StopReason::MaxTokens,
        "content_filter" => StopReason::Refusal,
        "tool_calls" | "function_call" => StopReason::ToolUse,
        _ => StopReason::Other,
    }
}

fn usage_of(usage: &Value) -> Usage {
    let prompt = number(usage, "prompt_tokens");
    let cached = usage
        .get("prompt_tokens_details")
        .and_then(|details| details.get("cached_tokens"))
        .or_else(|| usage.get("cached_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let reasoning = usage
        .get("completion_tokens_details")
        .and_then(|details| details.get("reasoning_tokens"))
        .or_else(|| usage.get("reasoning_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Usage {
        input_tokens: prompt.saturating_sub(cached),
        output_tokens: number(usage, "completion_tokens"),
        cache_read_tokens: cached,
        cache_write_5m_tokens: 0,
        cache_write_1h_tokens: 0,
        reasoning_tokens: reasoning,
    }
}

fn number(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}
