use bh_provider::{ProviderError, ProviderRequest};
use bh_types::{ContentBlock, Effort, ReasoningStyle, Role};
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
) -> Result<Vec<u8>, ProviderError> {
    let mut messages = Vec::with_capacity(request.messages.len() + 1);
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
        let text = message
            .blocks
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text(text) => Some(text.text.as_str()),
                ContentBlock::Reasoning(_)
                | ContentBlock::ToolUse(_)
                | ContentBlock::ToolResult(_)
                | ContentBlock::Image(_) => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        if text.is_empty() {
            continue;
        }
        let role = match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        messages.push(json!({ "role": role, "content": text }));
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
    apply_reasoning(&mut body, reasoning, request.reasoning.effort);
    body::to_bytes(&Value::Object(body))
}

fn apply_reasoning(body: &mut Map<String, Value>, style: &ReasoningStyle, effort: Effort) {
    match style {
        ReasoningStyle::None => {}
        ReasoningStyle::EffortField(field) => {
            if let Some(level) = body::effort(effort) {
                body.insert(field.clone(), json!(level));
            }
        }
        ReasoningStyle::NestedEffort(path) => {
            if let Some(level) = body::effort(effort) {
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
