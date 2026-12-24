use std::collections::{BTreeMap, HashSet};

use bh_provider::{BlockKind, ProviderError, ProviderEvent, SseEvent};
use bh_types::{
    ContentBlock, JsonText, ProviderKind, ReasoningBlock, StopReason, TextBlock, ToolCallId,
    ToolUseBlock, Usage,
};
use serde_json::{Value, json};

use crate::stream::{Decode, Item};

const REASONING_INDEX: u32 = 0;
const TEXT_INDEX: u32 = 1;
const DONE_MARKER: &str = "[DONE]";
pub(crate) const MAX_CALLS: u64 = 100;
const MAX_IDENTIFIER_BYTES: usize = 256;
pub(crate) const MAX_ARGUMENT_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_TOTAL_ARGUMENT_BYTES: usize = 4 * MAX_ARGUMENT_BYTES;

#[derive(Default)]
struct PendingCall {
    id: Option<String>,
    name: Option<String>,
    arguments: String,
    started: bool,
}

pub(crate) struct ChatDecoder {
    model: String,
    reasoning_fields: Vec<String>,
    kind: ProviderKind,
    origin: Option<String>,
    started: bool,
    text: Option<String>,
    reasoning: Option<(String, String)>,
    details: Vec<Value>,
    finish_reason: Option<String>,
    usage: Usage,
    calls: BTreeMap<u32, PendingCall>,
    argument_bytes: usize,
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
            details: Vec::new(),
            finish_reason: None,
            usage: Usage::default(),
            calls: BTreeMap::new(),
            argument_bytes: 0,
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
            if let Err(error) = self.apply_tools(delta, out) {
                self.completed = true;
                self.calls.clear();
                out.push(Err(error));
                return;
            }
        }
        if let Some(reason) = string(choice, "finish_reason") {
            self.finish_reason = Some(reason.to_owned());
        }
    }

    fn apply_reasoning(&mut self, delta: &Value, out: &mut Vec<Item>) {
        if let Some(details) = delta.get("reasoning_details").and_then(Value::as_array)
            && self
                .reasoning_fields
                .iter()
                .any(|field| field == "reasoning_details")
        {
            for detail in details.iter().filter(|value| value.is_object()) {
                self.details.push(detail.clone());
            }
            if !self.details.is_empty() && self.reasoning.is_none() {
                out.push(Ok(ProviderEvent::BlockStart {
                    index: REASONING_INDEX,
                    kind: BlockKind::Reasoning,
                }));
                self.reasoning = Some(("reasoning".to_owned(), String::new()));
            }
        }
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
        if self.text.is_none() {
            self.close_reasoning(out);
        }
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

    fn apply_tools(&mut self, delta: &Value, out: &mut Vec<Item>) -> Result<(), ProviderError> {
        let Some(tools) = delta.get("tool_calls").filter(|value| !value.is_null()) else {
            return Ok(());
        };
        let tools = tools
            .as_array()
            .ok_or_else(|| protocol("tool_calls must be an array"))?;
        if !tools.is_empty() {
            self.close_reasoning(out);
        }
        for tool in tools {
            let index = tool
                .get("index")
                .and_then(Value::as_u64)
                .filter(|index| *index < MAX_CALLS)
                .and_then(|index| u32::try_from(index).ok())
                .or_else(|| {
                    (self.calls.len() == 1).then(|| *self.calls.keys().next().unwrap_or(&0))
                })
                .ok_or_else(|| {
                    protocol("a tool call has an invalid index or exceeds the call limit")
                })?;
            if let Some(kind) = tool.get("type").filter(|value| !value.is_null())
                && kind.as_str() != Some("function")
            {
                return Err(protocol(
                    "the provider returned an unsupported tool call type",
                ));
            }
            let call = self.calls.entry(index).or_default();
            set_identifier(&mut call.id, tool.get("id"), false)?;
            if let Some(function) = tool.get("function").filter(|value| !value.is_null()) {
                if !function.is_object() {
                    return Err(protocol("a tool call function must be an object"));
                }
                set_identifier(&mut call.name, function.get("name"), true)?;
                if let Some(arguments) = function.get("arguments").filter(|value| !value.is_null())
                {
                    let fragment = arguments
                        .as_str()
                        .ok_or_else(|| protocol("tool arguments must arrive as text fragments"))?;
                    if fragment.len() > MAX_ARGUMENT_BYTES.saturating_sub(call.arguments.len())
                        || fragment.len()
                            > MAX_TOTAL_ARGUMENT_BYTES.saturating_sub(self.argument_bytes)
                    {
                        return Err(protocol("tool arguments exceed the response size limit"));
                    }
                    call.arguments.push_str(fragment);
                    self.argument_bytes += fragment.len();
                    if call.started && !fragment.is_empty() {
                        out.push(Ok(ProviderEvent::ToolArgumentsDelta {
                            index: index + 2,
                            fragment: fragment.to_owned(),
                        }));
                    }
                }
            }
            if !call.started
                && let (Some(id), Some(name)) = (&call.id, &call.name)
            {
                call.started = true;
                out.push(Ok(ProviderEvent::BlockStart {
                    index: index + 2,
                    kind: BlockKind::ToolUse {
                        call_id: ToolCallId::new(id),
                        name: name.clone(),
                    },
                }));
                if !call.arguments.is_empty() {
                    out.push(Ok(ProviderEvent::ToolArgumentsDelta {
                        index: index + 2,
                        fragment: call.arguments.clone(),
                    }));
                }
            }
        }
        Ok(())
    }

    fn completed_tools(&mut self, inferred: bool) -> Result<Vec<Item>, ProviderError> {
        let reason = self.finish_reason.as_deref().map(stop_reason);
        if self.calls.is_empty() && reason == Some(StopReason::ToolUse) {
            return Err(protocol(
                "the provider ended for tool calls without returning a call",
            ));
        }
        if inferred
            && self.calls.values().any(|call| {
                call.id.is_none()
                    || call.name.is_none()
                    || (!call.arguments.trim().is_empty()
                        && serde_json::from_str::<Value>(&call.arguments).is_err())
            })
        {
            return Err(ProviderError::TruncatedStream);
        }
        let mut ids = HashSet::new();
        std::mem::take(&mut self.calls)
            .into_iter()
            .map(|(index, call)| {
                let id = call
                    .id
                    .ok_or_else(|| protocol("a completed tool call is missing its id"))?;
                let name = call.name.ok_or_else(|| {
                    protocol("a completed tool call is missing its function name")
                })?;
                if !ids.insert(id.clone()) {
                    return Err(protocol("the provider returned duplicate tool call ids"));
                }
                let call_id = ToolCallId::new(id);
                Ok(tool_arguments(&call_id, call.arguments).map(|arguments| {
                    ProviderEvent::BlockDone {
                        index: index + 2,
                        block: ContentBlock::ToolUse(ToolUseBlock {
                            call_id,
                            name,
                            arguments,
                            provider_item_id: None,
                        }),
                    }
                }))
            })
            .collect()
    }

    fn complete(&mut self, inferred: bool) -> Vec<Item> {
        if self.completed {
            return Vec::new();
        }
        self.completed = true;
        let cut_off = matches!(
            self.finish_reason.as_deref().map(stop_reason),
            Some(StopReason::MaxTokens | StopReason::Refusal)
        );
        let calls = if cut_off {
            self.calls.clear();
            Vec::new()
        } else {
            match self.completed_tools(inferred) {
                Ok(calls) => calls,
                Err(error) => return vec![Err(error)],
            }
        };
        let stop_reason = if calls.is_empty() {
            self.finish_reason
                .as_deref()
                .map_or(StopReason::EndTurn, stop_reason)
        } else {
            StopReason::ToolUse
        };
        let mut out = Vec::new();
        self.close_reasoning(&mut out);
        if let Some(text) = self.text.take() {
            out.push(Ok(ProviderEvent::BlockDone {
                index: TEXT_INDEX,
                block: ContentBlock::Text(TextBlock { text }),
            }));
        }
        out.extend(calls);
        out.push(Ok(ProviderEvent::MessageStop {
            stop_reason,
            raw_stop: self.finish_reason.take(),
            usage: self.usage,
        }));
        out
    }

    fn close_reasoning(&mut self, out: &mut Vec<Item>) {
        if let Some((field, reasoning)) = self.reasoning.take() {
            out.push(self.reasoning_block(&field, reasoning));
            self.details.clear();
        }
    }

    fn reasoning_block(&self, field: &str, reasoning: String) -> Item {
        let mut stored = json!({ "field": field, "text": reasoning, "model": self.model });
        if !self.details.is_empty() {
            stored["reasoning_details"] = json!(self.details);
        }
        let raw =
            serde_json::value::to_raw_value(&stored).map_err(|error| ProviderError::Protocol {
                message: format!("the reasoning text could not be stored: {error}"),
            })?;
        Ok(ProviderEvent::BlockDone {
            index: REASONING_INDEX,
            block: ContentBlock::Reasoning(ReasoningBlock {
                provider: self.kind,
                origin: self.origin.clone(),
                raw,
                summary: (!reasoning.is_empty()).then_some(reasoning),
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
            let inferred = self.finish_reason.is_none() && !self.calls.is_empty();
            let items = self.complete(inferred);
            self.completed = true;
            return items;
        }
        if event.data.trim().is_empty() {
            return Vec::new();
        }
        let Ok(data) = serde_json::from_str::<Value>(&event.data) else {
            if !self.calls.is_empty() {
                self.completed = true;
                self.calls.clear();
                return vec![Err(protocol(
                    "the provider sent an unreadable chunk during a tool call",
                ))];
            }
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
        if self.completed {
            Vec::new()
        } else if self.finish_reason.is_some() {
            self.complete(false)
        } else if !self.calls.is_empty() {
            self.completed = true;
            self.calls.clear();
            vec![Err(ProviderError::TruncatedStream)]
        } else {
            Vec::new()
        }
    }
}

pub(crate) fn protocol(message: &str) -> ProviderError {
    ProviderError::Protocol {
        message: message.to_owned(),
    }
}

pub(crate) fn valid_identifier(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_IDENTIFIER_BYTES && !value.chars().any(char::is_control)
}

pub(crate) fn tool_arguments(
    call_id: &ToolCallId,
    arguments: String,
) -> Result<JsonText, ProviderError> {
    let arguments = if arguments.trim().is_empty() {
        "{}".to_owned()
    } else {
        arguments
    };
    if let Some(repaired) = bh_types::repaired_tool_arguments(&arguments) {
        return JsonText::new(repaired).map_err(|_| malformed(call_id, arguments));
    }
    Err(malformed(call_id, arguments))
}

fn malformed(call_id: &ToolCallId, raw: String) -> ProviderError {
    ProviderError::MalformedToolArguments {
        call_id: call_id.clone(),
        raw,
    }
}

fn set_identifier(
    current: &mut Option<String>,
    value: Option<&Value>,
    allow_prefix: bool,
) -> Result<(), ProviderError> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(());
    };
    let value = value
        .as_str()
        .ok_or_else(|| protocol("tool identifiers must be strings"))?;
    if value.is_empty() {
        return Ok(());
    }
    if !valid_identifier(value) {
        return Err(protocol(
            "a tool identifier is too long or contains control characters",
        ));
    }
    if let Some(known) = current.as_deref() {
        if known == value {
            return Ok(());
        }
        if allow_prefix && value.starts_with(known) {
            *current = Some(value.to_owned());
            return Ok(());
        }
        return Err(protocol(
            "a tool call changed its identifier within one response",
        ));
    }
    *current = Some(value.to_owned());
    Ok(())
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
    let details = usage.get("prompt_tokens_details");
    let cached = details
        .and_then(|details| details.get("cached_tokens"))
        .or_else(|| usage.get("cached_tokens"))
        .or_else(|| usage.get("prompt_cache_hit_tokens"))
        .or_else(|| usage.get("cache_read_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let (written, written_short, written_long) = crate::stream::cache_writes(details, usage);
    let reasoning = usage
        .get("completion_tokens_details")
        .and_then(|details| details.get("reasoning_tokens"))
        .or_else(|| usage.get("reasoning_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Usage {
        input_tokens: prompt.saturating_sub(cached).saturating_sub(written),
        output_tokens: number(usage, "completion_tokens"),
        cache_read_tokens: cached,
        cache_write_5m_tokens: written_short,
        cache_write_1h_tokens: written_long,
        reasoning_tokens: reasoning,
    }
}

fn number(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}
