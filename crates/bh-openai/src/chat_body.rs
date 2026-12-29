use bh_provider::{ProviderError, ProviderRequest};
use bh_types::{ContentBlock, Effort, Message, ProviderKind, ReasoningStyle, Role};
use serde_json::{Map, Value, json};

use crate::{TokenLimitField, body};

const RESERVED_FIELDS: &[&str] = &[
    "model",
    "messages",
    "stream",
    "stream_options",
    "max_tokens",
    "max_completion_tokens",
    "tools",
    "tool_choice",
];

pub(crate) fn encode(
    request: &ProviderRequest,
    reasoning: &ReasoningStyle,
    token_limit: TokenLimitField,
    kind: ProviderKind,
    origin: Option<&str>,
    reasoning_fields: &[String],
) -> Result<Vec<u8>, ProviderError> {
    let mut messages = Vec::with_capacity(request.messages.len() + 1);
    let legacy_origin = origin
        .and_then(|endpoint| reqwest::Url::parse(endpoint).ok())
        .map(|endpoint| endpoint.origin().ascii_serialization());
    let system = request
        .system
        .segments
        .iter()
        .map(|segment| segment.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    if !system.is_empty() {
        messages.push(json!({ "role": "system", "content": system }));
    }
    for message in &request.messages {
        match message.role {
            Role::User => push_user(&mut messages, message),
            Role::Assistant => {
                if let Some(encoded) = assistant(
                    message,
                    &request.model,
                    kind,
                    origin,
                    legacy_origin.as_deref(),
                    reasoning_fields,
                )? {
                    messages.push(encoded);
                }
            }
        }
    }
    let mut body = Map::new();
    body.insert("model".to_owned(), json!(request.model));
    body.insert("messages".to_owned(), Value::Array(messages));
    body.insert("stream".to_owned(), Value::Bool(true));
    body.insert(
        "stream_options".to_owned(),
        json!({ "include_usage": true }),
    );
    let limit_field = match token_limit {
        TokenLimitField::MaxTokens => "max_tokens",
        TokenLimitField::MaxCompletionTokens => "max_completion_tokens",
    };
    body.insert(limit_field.to_owned(), json!(request.max_output_tokens));
    if !request.tools.is_empty() {
        let tools: Vec<_> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.input_schema,
                    },
                })
            })
            .collect();
        body.insert("tools".to_owned(), Value::Array(tools));
        body.insert("tool_choice".to_owned(), json!("auto"));
    }
    apply_reasoning(&mut body, reasoning, request.reasoning.effort, origin);
    body::apply_cache(&mut body, request, kind, origin, false);
    body::to_bytes(&Value::Object(body))
}

fn push_user(messages: &mut Vec<Value>, message: &Message) {
    let mut content: Vec<Value> = Vec::new();
    let mut text: Vec<&str> = Vec::new();
    for block in &message.blocks {
        match block {
            ContentBlock::Text(block) => text.push(block.text.as_str()),
            ContentBlock::Image(image) => {
                push_text_parts(&mut content, &mut text);
                content.push(json!({
                    "type": "image_url",
                    "image_url": {
                        "url": format!("data:{};base64,{}", image.media_type, image.data),
                    },
                }));
            }
            ContentBlock::ToolResult(result) => {
                push_content(messages, &mut content, &mut text);
                messages.push(json!({ "role": "tool", "tool_call_id": result.call_id.as_str(), "content": body::result_text(result) }));
            }
            _ => {}
        }
    }
    push_content(messages, &mut content, &mut text);
}

fn push_text_parts(content: &mut Vec<Value>, text: &mut Vec<&str>) {
    let joined = text.join("\n\n");
    text.clear();
    if !joined.is_empty() {
        content.push(json!({ "type": "text", "text": joined }));
    }
}

fn push_content(messages: &mut Vec<Value>, content: &mut Vec<Value>, text: &mut Vec<&str>) {
    push_text_parts(content, text);
    if content.is_empty() {
        return;
    }
    if content.iter().all(|part| part["type"] == "text") {
        let joined = content
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        content.clear();
        if !joined.is_empty() {
            messages.push(json!({ "role": "user", "content": joined }));
        }
    } else {
        messages.push(json!({ "role": "user", "content": Value::Array(std::mem::take(content)) }));
    }
}

fn assistant(
    message: &Message,
    model: &str,
    kind: ProviderKind,
    origin: Option<&str>,
    legacy_origin: Option<&str>,
    reasoning_fields: &[String],
) -> Result<Option<Value>, ProviderError> {
    let mut text = Vec::new();
    let mut calls = Vec::new();
    let mut encoded = json!({ "role": "assistant", "content": null });
    for block in &message.blocks {
        match block {
            ContentBlock::Text(block) => text.push(block.text.as_str()),
            ContentBlock::ToolUse(call) => {
                body::check_arguments(call)?;
                calls.push(
                    json!({ "id": call.call_id.as_str(), "type": "function", "function": {
                    "name": call.name,
                    "arguments": call.arguments.as_str(),
                } }),
                );
            }
            ContentBlock::Reasoning(block)
                if block.provider == kind
                    && message
                        .origin
                        .as_ref()
                        .is_none_or(|source| source.provider == kind && source.model == model) =>
            {
                let raw: Value = serde_json::from_str(block.raw.get()).map_err(|_| {
                    ProviderError::InvalidRequest {
                        reason: "stored reasoning is not valid JSON".to_owned(),
                    }
                })?;
                let bound = (origin.is_some() && block.origin.as_deref() == origin)
                    || (legacy_origin.is_some()
                        && block.origin.as_deref() == legacy_origin
                        && raw.get("model").is_none());
                let matching_model = raw
                    .get("model")
                    .and_then(Value::as_str)
                    .map_or_else(|| message.origin.is_some(), |source| source == model);
                if bound
                    && matching_model
                    && reasoning_fields
                        .iter()
                        .any(|field| field == "reasoning_details")
                    && let Some(details) = raw.get("reasoning_details").and_then(Value::as_array)
                    && !details.is_empty()
                    && details.iter().all(Value::is_object)
                {
                    let entries = encoded
                        .as_object_mut()
                        .expect("assistant message")
                        .entry("reasoning_details")
                        .or_insert_with(|| json!([]));
                    if let Some(entries) = entries.as_array_mut() {
                        entries.extend(details.iter().cloned());
                    }
                } else if let (Some(field), Some(value)) = (
                    raw.get("field").and_then(Value::as_str),
                    raw.get("text").and_then(Value::as_str),
                ) && bound
                    && matching_model
                    && field != "reasoning_details"
                    && reasoning_fields.iter().any(|allowed| allowed == field)
                    && !matches!(
                        field,
                        "role" | "content" | "tool_calls" | "tool_call_id" | "function_call"
                    )
                {
                    encoded[field] = json!(value);
                }
            }
            _ => {}
        }
    }
    let text = text.join("\n\n");
    if !text.is_empty() {
        encoded["content"] = json!(text);
    }
    let calls_empty = calls.is_empty();
    if !calls_empty {
        encoded["tool_calls"] = Value::Array(calls);
    }
    Ok((!text.is_empty() || !calls_empty).then_some(encoded))
}

fn apply_reasoning(
    body: &mut Map<String, Value>,
    style: &ReasoningStyle,
    effort: Effort,
    origin: Option<&str>,
) {
    let endpoint = origin.and_then(|url| reqwest::Url::parse(url).ok());
    let host = endpoint.as_ref().and_then(reqwest::Url::host_str);
    let explicit_off = matches!(
        host,
        Some(
            "ai-gateway.vercel.sh"
                | "openrouter.ai"
                | "api.x.ai"
                | "api.mistral.ai"
                | "api.groq.com"
                | "api.refuseless.com"
        )
    );
    let level = (explicit_off || effort != Effort::None).then(|| effort.name());
    match style {
        ReasoningStyle::None => {}
        ReasoningStyle::EffortField(field) => {
            if host == Some("api.deepseek.com") && field == "reasoning_effort" {
                let state = if effort == Effort::None {
                    "disabled"
                } else {
                    "enabled"
                };
                body.insert("thinking".to_owned(), json!({"type":state}));
            }
            if let Some(level) = level {
                body.insert(field.clone(), json!(level));
            }
        }
        ReasoningStyle::NestedEffort(path) => {
            if let Some(level) = level {
                insert_path(body, path, json!(level));
            }
        }
        ReasoningStyle::ThinkingToggle(path) => {
            let state = if effort == Effort::None {
                "disabled"
            } else {
                "enabled"
            };
            insert_path(body, path, json!({ "type": state }));
        }
    }
}

fn insert_path(object: &mut Map<String, Value>, path: &str, value: Value) {
    let Some((head, rest)) = path.split_once('.') else {
        object.insert(path.to_owned(), value);
        return;
    };
    let child = object
        .entry(head)
        .or_insert_with(|| Value::Object(Map::new()));
    if !child.is_object() {
        *child = Value::Object(Map::new());
    }
    if let Value::Object(child) = child {
        insert_path(child, rest, value);
    }
}

pub(crate) fn check_reasoning(style: &ReasoningStyle) -> Result<(), ProviderError> {
    let (path, first, well_formed) = match style {
        ReasoningStyle::None => return Ok(()),
        ReasoningStyle::EffortField(field) => (field, field.as_str(), !field.is_empty()),
        ReasoningStyle::NestedEffort(path) | ReasoningStyle::ThinkingToggle(path) => (
            path,
            path.split_once('.').map_or(path.as_str(), |(head, _)| head),
            path.split('.').all(|segment| !segment.is_empty()),
        ),
    };
    if well_formed && !RESERVED_FIELDS.contains(&first) {
        return Ok(());
    }
    Err(ProviderError::InvalidRequest {
        reason: format!(
            "reasoning field {path:?} is empty, has an empty segment or replaces a required request field"
        ),
    })
}
