use std::collections::{BTreeMap, BTreeSet, HashSet};

use bh_provider::{BlockKind, ProviderError, ProviderEvent, SseEvent};
use bh_types::{
    ContentBlock, ProviderKind, ReasoningBlock, StopReason, TextBlock, ToolCallId, ToolUseBlock,
    Usage,
};
use serde_json::Value;

use crate::{
    body,
    chat_stream::{
        MAX_ARGUMENT_BYTES, MAX_CALLS, MAX_TOTAL_ARGUMENT_BYTES, protocol, tool_arguments,
        valid_identifier,
    },
    stream::{Decode, Item},
};

struct PendingCall {
    item_id: String,
    call_id: String,
    name: String,
    arguments: String,
}

impl PendingCall {
    fn from_item(item: &Value) -> Result<Self, ProviderError> {
        Ok(Self {
            item_id: identifier(item, "id")?,
            call_id: identifier(item, "call_id")?,
            name: identifier(item, "name")?,
            arguments: String::new(),
        })
    }

    fn same_call(&self, other: &Self) -> bool {
        self.item_id == other.item_id && self.call_id == other.call_id && self.name == other.name
    }
}

pub(crate) struct ResponsesDecoder {
    kind: ProviderKind,
    origin: Option<String>,
    pending: BTreeMap<u32, PendingCall>,
    ready: BTreeMap<u32, Result<ToolUseBlock, ProviderError>>,
    call_ids: HashSet<String>,
    reasoning_items: BTreeSet<u32>,
    argument_bytes: usize,
    finished: bool,
}

impl ResponsesDecoder {
    pub(crate) fn new(model: &str, kind: ProviderKind, endpoint: Option<&str>) -> Self {
        Self {
            kind,
            origin: body::replay_origin(endpoint, model),
            pending: BTreeMap::new(),
            ready: BTreeMap::new(),
            call_ids: HashSet::new(),
            reasoning_items: BTreeSet::new(),
            argument_bytes: 0,
            finished: false,
        }
    }

    fn apply(&mut self, kind: &str, data: &Value) -> Result<Vec<Item>, ProviderError> {
        if kind == "response.completed" {
            return self.complete(data.get("response"));
        }
        Ok(self.events(kind, data)?.into_iter().map(Ok).collect())
    }

    fn events(&mut self, kind: &str, data: &Value) -> Result<Vec<ProviderEvent>, ProviderError> {
        let index = data
            .get("output_index")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok());
        Ok(match kind {
            "response.created" => {
                let response = data.get("response");
                vec![ProviderEvent::MessageStart {
                    id: text(response, "id"),
                    model: text(response, "model"),
                    usage: usage(response),
                }]
            }
            "response.output_item.added" => self.start_item(index, data.get("item"))?,
            "response.function_call_arguments.delta" => self.append_arguments(index, data)?,
            "response.output_item.done" => match data.get("item") {
                Some(item) => self.finish_item(required(index)?, item)?,
                None => return Err(protocol("a completed output item is missing")),
            },
            "response.reasoning_summary_text.delta" => index.map_or_else(Vec::new, |index| {
                vec![ProviderEvent::ReasoningSummaryDelta {
                    index,
                    text: text(Some(data), "delta"),
                }]
            }),
            "response.output_text.delta" => index.map_or_else(Vec::new, |index| {
                vec![ProviderEvent::TextDelta {
                    index,
                    text: text(Some(data), "delta"),
                }]
            }),
            "response.output_text.done" => index.map_or_else(Vec::new, |index| {
                vec![ProviderEvent::BlockDone {
                    index,
                    block: ContentBlock::Text(TextBlock {
                        text: text(Some(data), "text"),
                    }),
                }]
            }),
            "response.incomplete" => self.incomplete(data.get("response")),
            "response.failed" => {
                let message = data
                    .get("response")
                    .and_then(|value| value.get("error"))
                    .and_then(|value| value.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("the response failed");
                return Err(ProviderError::Stream {
                    kind: "response_failed".to_owned(),
                    message: message.to_owned(),
                });
            }
            "error" => {
                return Err(ProviderError::Stream {
                    kind: text(Some(data), "code"),
                    message: text(Some(data), "message"),
                });
            }
            "response.in_progress"
            | "response.queued"
            | "response.content_part.added"
            | "response.content_part.done"
            | "response.function_call_arguments.done" => Vec::new(),
            other => vec![ProviderEvent::Warning {
                code: other.to_owned(),
                message: "unknown streaming event".to_owned(),
            }],
        })
    }

    fn start_item(
        &mut self,
        index: Option<u32>,
        item: Option<&Value>,
    ) -> Result<Vec<ProviderEvent>, ProviderError> {
        let Some(item) = item else {
            return Ok(Vec::new());
        };
        match item_type(item) {
            Some("message") => Ok(index.map_or_else(Vec::new, |index| {
                vec![ProviderEvent::BlockStart {
                    index,
                    kind: BlockKind::Text,
                }]
            })),
            Some("reasoning") => Ok(index.map_or_else(Vec::new, |index| {
                vec![ProviderEvent::BlockStart {
                    index,
                    kind: BlockKind::Reasoning,
                }]
            })),
            Some("function_call") => self.start_call(required(index)?, item),
            _ => Ok(Vec::new()),
        }
    }

    fn start_call(
        &mut self,
        index: u32,
        item: &Value,
    ) -> Result<Vec<ProviderEvent>, ProviderError> {
        self.admit_call(index)?;
        let mut call = PendingCall::from_item(item)?;
        let initial = optional_text(item, "arguments")?;
        self.reserve(0, initial.len())?;
        call.arguments.push_str(initial);
        let mut events = vec![ProviderEvent::BlockStart {
            index,
            kind: BlockKind::ToolUse {
                call_id: ToolCallId::new(&call.call_id),
                name: call.name.clone(),
            },
        }];
        if !initial.is_empty() {
            events.push(ProviderEvent::ToolArgumentsDelta {
                index,
                fragment: initial.to_owned(),
            });
        }
        self.pending.insert(index, call);
        Ok(events)
    }

    fn append_arguments(
        &mut self,
        index: Option<u32>,
        data: &Value,
    ) -> Result<Vec<ProviderEvent>, ProviderError> {
        let index = required(index)?;
        let fragment = data
            .get("delta")
            .and_then(Value::as_str)
            .ok_or_else(|| protocol("tool arguments must arrive as text fragments"))?;
        let current = self
            .pending
            .get(&index)
            .ok_or_else(|| protocol("tool arguments arrived for an unknown call"))?;
        if data
            .get("item_id")
            .and_then(Value::as_str)
            .is_some_and(|item_id| item_id != current.item_id)
        {
            return Err(protocol("tool arguments were addressed to another item"));
        }
        let current_len = current.arguments.len();
        self.reserve(current_len, current_len + fragment.len())?;
        if let Some(call) = self.pending.get_mut(&index) {
            call.arguments.push_str(fragment);
        }
        Ok(vec![ProviderEvent::ToolArgumentsDelta {
            index,
            fragment: fragment.to_owned(),
        }])
    }

    fn finish_item(
        &mut self,
        index: u32,
        item: &Value,
    ) -> Result<Vec<ProviderEvent>, ProviderError> {
        match item_type(item) {
            Some("function_call") => self.finish_call(index, item),
            Some("reasoning") => Ok(vec![self.finish_reasoning(index, item)?]),
            _ => Ok(Vec::new()),
        }
    }

    fn finish_call(
        &mut self,
        index: u32,
        item: &Value,
    ) -> Result<Vec<ProviderEvent>, ProviderError> {
        let call = PendingCall::from_item(item)?;
        let arguments = item
            .get("arguments")
            .and_then(Value::as_str)
            .ok_or_else(|| protocol("a completed tool call is missing its arguments"))?;
        let (streamed, events) = match self.pending.get(&index) {
            Some(started) if !started.same_call(&call) => {
                return Err(protocol(
                    "a tool call changed its identity within one response",
                ));
            }
            Some(started) => (started.arguments.len(), Vec::new()),
            None => {
                self.admit_call(index)?;
                (
                    0,
                    vec![ProviderEvent::BlockStart {
                        index,
                        kind: BlockKind::ToolUse {
                            call_id: ToolCallId::new(&call.call_id),
                            name: call.name.clone(),
                        },
                    }],
                )
            }
        };
        self.reserve(streamed, arguments.len())?;
        self.pending.remove(&index);
        if !self.call_ids.insert(call.call_id.clone()) {
            return Err(protocol("the provider returned duplicate tool call ids"));
        }
        let call_id = ToolCallId::new(call.call_id);
        let block = tool_arguments(&call_id, arguments.to_owned()).map(|arguments| ToolUseBlock {
            call_id,
            name: call.name,
            arguments,
            provider_item_id: Some(call.item_id),
        });
        self.ready.insert(index, block);
        Ok(events)
    }

    fn finish_reasoning(
        &mut self,
        index: u32,
        item: &Value,
    ) -> Result<ProviderEvent, ProviderError> {
        if !self.reasoning_items.insert(index) {
            return Err(protocol("a reasoning item completed twice"));
        }
        let raw =
            serde_json::value::to_raw_value(item).map_err(|error| ProviderError::Protocol {
                message: format!("the reasoning item could not be stored: {error}"),
            })?;
        let summary = item
            .get("summary")
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|part| part.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n\n")
            })
            .filter(|summary| !summary.is_empty());
        Ok(ProviderEvent::BlockDone {
            index,
            block: ContentBlock::Reasoning(ReasoningBlock {
                provider: self.kind,
                origin: self.origin.clone(),
                raw,
                summary,
            }),
        })
    }

    fn complete(&mut self, response: Option<&Value>) -> Result<Vec<Item>, ProviderError> {
        let mut events = Vec::new();
        let output = response
            .and_then(|value| value.get("output"))
            .and_then(Value::as_array);
        for (position, item) in output.into_iter().flatten().enumerate() {
            let index = u32::try_from(position)
                .map_err(|_| protocol("the response has too many output items"))?;
            if !self.ready.contains_key(&index) && !self.reasoning_items.contains(&index) {
                events.extend(self.finish_item(index, item)?.into_iter().map(Ok));
            }
        }
        if !self.pending.is_empty() {
            return Err(protocol("a tool call ended without its completed item"));
        }
        self.finished = true;
        let calls = std::mem::take(&mut self.ready);
        let stop_reason = if calls.is_empty() {
            StopReason::EndTurn
        } else {
            StopReason::ToolUse
        };
        events.extend(calls.into_iter().map(|(index, call)| {
            call.map(|call| ProviderEvent::BlockDone {
                index,
                block: ContentBlock::ToolUse(call),
            })
        }));
        let usage = usage(response);
        if response.and_then(|value| value.get("usage")).is_some() {
            events.push(Ok(ProviderEvent::UsageUpdate { usage }));
        }
        events.push(Ok(ProviderEvent::MessageStop {
            stop_reason,
            raw_stop: response
                .and_then(|value| value.get("status"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            usage,
        }));
        Ok(events)
    }

    fn incomplete(&mut self, response: Option<&Value>) -> Vec<ProviderEvent> {
        self.finished = true;
        self.pending.clear();
        self.ready.clear();
        let reason = response
            .and_then(|value| value.get("incomplete_details"))
            .and_then(|value| value.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or("incomplete");
        let stop_reason = if reason.contains("content_filter") {
            StopReason::Refusal
        } else if reason.contains("max_output_tokens") {
            StopReason::MaxTokens
        } else {
            StopReason::EndTurn
        };
        vec![ProviderEvent::MessageStop {
            stop_reason,
            raw_stop: Some(reason.to_owned()),
            usage: usage(response),
        }]
    }

    fn admit_call(&self, index: u32) -> Result<(), ProviderError> {
        if self.pending.contains_key(&index) || self.ready.contains_key(&index) {
            return Err(protocol("a tool call reused an output index"));
        }
        if u64::try_from(self.pending.len() + self.ready.len()).unwrap_or(u64::MAX) >= MAX_CALLS {
            return Err(protocol("the response exceeds the tool call limit"));
        }
        Ok(())
    }

    fn reserve(&mut self, previous: usize, next: usize) -> Result<(), ProviderError> {
        let others = self.argument_bytes.saturating_sub(previous);
        if next > MAX_ARGUMENT_BYTES || next > MAX_TOTAL_ARGUMENT_BYTES.saturating_sub(others) {
            return Err(protocol("tool arguments exceed the response size limit"));
        }
        self.argument_bytes = others + next;
        Ok(())
    }

    fn calls_active(&self) -> bool {
        !self.pending.is_empty() || !self.ready.is_empty()
    }

    fn fail(&mut self, error: ProviderError) -> Vec<Item> {
        self.finished = true;
        self.pending.clear();
        self.ready.clear();
        vec![Err(error)]
    }
}

impl Decode for ResponsesDecoder {
    fn decode(&mut self, event: &SseEvent) -> Vec<Item> {
        if self.finished {
            return Vec::new();
        }
        let Ok(data) = serde_json::from_str::<Value>(&event.data) else {
            if self.calls_active() || carries_items(&event.event) {
                return self.fail(protocol(
                    "the provider sent an unreadable event that can carry tool calls",
                ));
            }
            return vec![Ok(ProviderEvent::Warning {
                code: "unreadable_event".to_owned(),
                message: event.event.clone(),
            })];
        };
        let kind = match event.event.as_str() {
            "" | "message" => data
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("message"),
            kind => kind,
        };
        match self.apply(kind, &data) {
            Ok(items) => items,
            Err(error) => self.fail(error),
        }
    }

    fn end_of_stream(&mut self) -> Vec<Item> {
        if self.finished || !self.calls_active() {
            return Vec::new();
        }
        self.fail(ProviderError::TruncatedStream)
    }
}

fn carries_items(kind: &str) -> bool {
    kind.starts_with("response.output_item.")
        || kind.starts_with("response.function_call_arguments.")
        || kind == "response.completed"
}

fn required(index: Option<u32>) -> Result<u32, ProviderError> {
    index.ok_or_else(|| protocol("an output item has no valid output index"))
}

fn item_type(item: &Value) -> Option<&str> {
    item.get("type").and_then(Value::as_str)
}

fn identifier(item: &Value, key: &str) -> Result<String, ProviderError> {
    item.get(key)
        .and_then(Value::as_str)
        .filter(|value| valid_identifier(value))
        .map(str::to_owned)
        .ok_or_else(|| protocol("a tool call identifier is missing, too long or malformed"))
}

fn optional_text<'a>(item: &'a Value, key: &str) -> Result<&'a str, ProviderError> {
    match item.get(key) {
        None | Some(Value::Null) => Ok(""),
        Some(value) => value
            .as_str()
            .ok_or_else(|| protocol("tool arguments must arrive as text fragments")),
    }
}

fn text(value: Option<&Value>, key: &str) -> String {
    value
        .and_then(|value| value.get(key))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn usage(response: Option<&Value>) -> Usage {
    let Some(usage) = response.and_then(|value| value.get("usage")) else {
        return Usage::default();
    };
    let details = usage.get("input_tokens_details");
    let cached = details
        .map_or(0, |details| number(details, "cached_tokens"))
        .max(number(usage, "cache_read_input_tokens"));
    let (written, written_short, written_long) = cache_writes(details, usage);
    Usage {
        input_tokens: number(usage, "input_tokens")
            .saturating_sub(cached)
            .saturating_sub(written),
        output_tokens: number(usage, "output_tokens"),
        cache_read_tokens: cached,
        cache_write_5m_tokens: written_short,
        cache_write_1h_tokens: written_long,
        reasoning_tokens: usage
            .get("output_tokens_details")
            .map_or(0, |details| number(details, "reasoning_tokens")),
    }
}

fn cache_writes(details: Option<&Value>, usage: &Value) -> (u64, u64, u64) {
    let total = details
        .and_then(|details| details.get("cache_write_tokens"))
        .or_else(|| usage.get("cache_write_tokens"))
        .or_else(|| usage.get("cache_creation_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let split = details.and_then(|details| details.get("cache_write_tokens_details"));
    let short = split
        .and_then(|split| split.get("ttl_30m_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let long = split
        .and_then(|split| split.get("ttl_12h_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if short + long == 0 {
        (total, total, 0)
    } else {
        (total.max(short + long), short, long)
    }
}

fn number(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}
