use bh_provider::{ProviderError, ProviderRequest};
use bh_types::{
    ContentBlock, Effort, Message, ProviderKind, ReasoningBlock, Role, ToolResultBlock,
    ToolResultPart, ToolUseBlock,
};
use serde_json::{Value, json};

pub(crate) fn encode(
    request: &ProviderRequest,
    kind: ProviderKind,
    endpoint: Option<&str>,
) -> Result<Vec<u8>, ProviderError> {
    let origin = replay_origin(endpoint, &request.model);
    let mut input = Vec::new();
    for message in &request.messages {
        match message.role {
            Role::User => push_user(&mut input, message),
            Role::Assistant => {
                push_assistant(&mut input, message, &request.model, kind, origin.as_deref())?;
            }
        }
    }
    let instructions = request
        .system
        .segments
        .iter()
        .map(|segment| segment.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut body = json!({
        "model": request.model,
        "store": false,
        "stream": true,
        "input": input,
        "max_output_tokens": request.max_output_tokens,
    });
    if !instructions.is_empty() {
        body["instructions"] = Value::String(instructions);
    }
    if !request.tools.is_empty() {
        body["tools"] = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.input_schema,
                    "strict": false,
                })
            })
            .collect();
        body["tool_choice"] = json!("auto");
    }
    if let Some(effort) = effort(request.reasoning.effort) {
        body["reasoning"] = json!({ "effort": effort });
        body["include"] = json!(["reasoning.encrypted_content"]);
    }
    if kind == ProviderKind::OpenAi
        && let Some(key) = &request.cache.key
    {
        body["prompt_cache_key"] = Value::String(key.clone());
    }
    to_bytes(&body)
}

pub(crate) fn replay_origin(endpoint: Option<&str>, model: &str) -> Option<String> {
    endpoint.map(|endpoint| json!([endpoint, model]).to_string())
}

fn push_user(input: &mut Vec<Value>, message: &Message) {
    let mut parts = Vec::new();
    for block in &message.blocks {
        match block {
            ContentBlock::Text(text) => {
                parts.push(json!({ "type": "input_text", "text": text.text }));
            }
            ContentBlock::Image(image) => {
                parts.push(input_image(image));
            }
            ContentBlock::ToolResult(result) => {
                flush(input, "user", &mut parts);
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": result.call_id.as_str(),
                    "output": result_text(result),
                }));
            }
            _ => {}
        }
    }
    flush(input, "user", &mut parts);
}

fn input_image(image: &bh_types::ImageBlock) -> Value {
    json!({
        "type": "input_image",
        "image_url": format!("data:{};base64,{}", image.media_type, image.data),
    })
}

fn push_assistant(
    input: &mut Vec<Value>,
    message: &Message,
    model: &str,
    kind: ProviderKind,
    origin: Option<&str>,
) -> Result<(), ProviderError> {
    let mut parts = Vec::new();
    for block in &message.blocks {
        match block {
            ContentBlock::Text(text) => {
                parts.push(json!({ "type": "output_text", "text": text.text }));
            }
            ContentBlock::ToolUse(call) => {
                check_arguments(call)?;
                flush(input, "assistant", &mut parts);
                input.push(json!({
                    "type": "function_call",
                    "call_id": call.call_id.as_str(),
                    "name": call.name,
                    "arguments": call.arguments.as_str(),
                }));
            }
            ContentBlock::Reasoning(reasoning)
                if replayable(reasoning, message, model, kind, origin) =>
            {
                if let Some(item) = reasoning_item(reasoning)? {
                    flush(input, "assistant", &mut parts);
                    input.push(item);
                }
            }
            _ => {}
        }
    }
    flush(input, "assistant", &mut parts);
    Ok(())
}

fn flush(input: &mut Vec<Value>, role: &str, parts: &mut Vec<Value>) {
    if !parts.is_empty() {
        input.push(json!({ "role": role, "content": std::mem::take(parts) }));
    }
}

fn replayable(
    reasoning: &ReasoningBlock,
    message: &Message,
    model: &str,
    kind: ProviderKind,
    origin: Option<&str>,
) -> bool {
    reasoning.provider == kind
        && origin.is_some()
        && reasoning.origin.as_deref() == origin
        && message
            .origin
            .as_ref()
            .is_none_or(|source| source.provider == kind && source.model == model)
}

fn reasoning_item(reasoning: &ReasoningBlock) -> Result<Option<Value>, ProviderError> {
    let raw: Value =
        serde_json::from_str(reasoning.raw.get()).map_err(|_| ProviderError::InvalidRequest {
            reason: "stored reasoning is not valid JSON".to_owned(),
        })?;
    let Some(encrypted) = raw
        .get("encrypted_content")
        .and_then(Value::as_str)
        .filter(|encrypted| !encrypted.is_empty())
    else {
        return Ok(None);
    };
    if raw.get("type").and_then(Value::as_str) != Some("reasoning") {
        return Ok(None);
    }
    let summary = raw
        .get("summary")
        .filter(|summary| summary.is_array())
        .cloned()
        .unwrap_or_else(|| json!([]));
    Ok(Some(json!({
        "type": "reasoning",
        "summary": summary,
        "encrypted_content": encrypted,
    })))
}

pub(crate) fn check_arguments(call: &ToolUseBlock) -> Result<(), ProviderError> {
    if serde_json::from_str::<Value>(call.arguments.as_str()).is_ok_and(|value| value.is_object()) {
        return Ok(());
    }
    Err(ProviderError::InvalidRequest {
        reason: "tool arguments must be a JSON object".to_owned(),
    })
}

const ERROR_PREFIX: &str = "Error: ";
const IMAGE_NOTE: &str = "[an image was returned; it is attached in the next user message because this route cannot carry images inside a tool result]";
const MEDIA_NOTE: &str =
    "[a media file was returned but this route cannot show it in a tool result]";

pub(crate) fn result_text(result: &ToolResultBlock) -> String {
    let text = result
        .content
        .iter()
        .map(|part| match part {
            ToolResultPart::Text { text } => text.as_str(),
            ToolResultPart::Image(_) => IMAGE_NOTE,
            ToolResultPart::Media(_) => MEDIA_NOTE,
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    if result.is_error {
        format!("{ERROR_PREFIX}{text}")
    } else {
        text
    }
}

pub(crate) fn to_bytes(body: &Value) -> Result<Vec<u8>, ProviderError> {
    serde_json::to_vec(body).map_err(|error| ProviderError::InvalidRequest {
        reason: format!("the request body could not be encoded: {error}"),
    })
}

pub(crate) fn effort(effort: Effort) -> Option<&'static str> {
    match effort {
        Effort::None => None,
        Effort::Minimal | Effort::Low => Some("low"),
        Effort::Medium => Some("medium"),
        Effort::High | Effort::Xhigh | Effort::Max => Some("high"),
    }
}

#[cfg(test)]
mod tests {
    use bh_types::{ImageBlock, ToolCallId, ToolResultBlock, ToolResultPart};

    use super::result_text;

    #[test]
    fn an_image_in_a_tool_result_becomes_a_note() {
        let result = ToolResultBlock {
            call_id: ToolCallId::new("c1"),
            content: vec![
                ToolResultPart::Text {
                    text: "page read".to_owned(),
                },
                ToolResultPart::Image(ImageBlock {
                    media_type: "image/png".to_owned(),
                    data: "AA==".to_owned(),
                }),
            ],
            is_error: false,
        };
        let text = result_text(&result);
        assert!(text.starts_with("page read"));
        assert!(text.contains("next user message"));
    }
}
