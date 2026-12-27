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
    continued(request, kind, endpoint, None)
}

pub(crate) fn continued(
    request: &ProviderRequest,
    kind: ProviderKind,
    endpoint: Option<&str>,
    previous: Option<&str>,
) -> Result<Vec<u8>, ProviderError> {
    let store = kind == ProviderKind::OpenAi
        && request.cache.enabled
        && request.cache.stored_continuation
        && request.cache.chain.is_some();
    let previous = previous.filter(|_| {
        store
            && request
                .messages
                .last()
                .is_some_and(|message| message.role == Role::User)
    });
    let origin = replay_origin(endpoint, &request.model);
    let mut input = Vec::new();
    let offset = if previous.is_some() {
        request.messages.len() - 1
    } else {
        0
    };
    for message in &request.messages[offset..] {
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
        "store": store,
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
    if request.reasoning.effort == Effort::None
        && kind == ProviderKind::OpenAi
        && request.model.starts_with("gpt-5.")
        && crate::reasoning_levels(&request.model).contains(&Effort::None)
    {
        body["reasoning"] = json!({"effort":"none"});
    } else if let Some(effort) = effort(request.reasoning.effort) {
        body["reasoning"] = json!({ "effort": effort });
        if request.reasoning.display == bh_provider::ReasoningDisplay::Summarized {
            body["reasoning"]["summary"] = json!("auto");
        }
        body["include"] = json!(["reasoning.encrypted_content"]);
    }
    if let Some(id) = previous {
        body["previous_response_id"] = json!(id);
    }
    apply_cache(
        body.as_object_mut().expect("request object"),
        request,
        kind,
        endpoint,
        true,
    );
    to_bytes(&body)
}

pub(crate) fn apply_cache(
    body: &mut serde_json::Map<String, Value>,
    request: &ProviderRequest,
    kind: ProviderKind,
    endpoint: Option<&str>,
    responses: bool,
) {
    if !request.cache.enabled {
        return;
    }
    let Some(key) = &request.cache.key else {
        return;
    };
    body.insert("prompt_cache_key".to_owned(), json!(key));
    if kind == ProviderKind::Compatible {
        let gateway = endpoint.and_then(|url| reqwest::Url::parse(url).ok());
        let host = gateway.as_ref().and_then(reqwest::Url::host_str);
        if host == Some("ai-gateway.vercel.sh") {
            body.insert(
                "providerOptions".to_owned(),
                json!({"gateway":{"caching":"auto"}}),
            );
            return;
        }
        if host != Some("openrouter.ai") {
            return;
        }
        let model = request.model.trim_start_matches('~');
        if model.starts_with("anthropic/") {
            body.insert("cache_control".to_owned(), json!({"type":"ephemeral"}));
        } else if (model.starts_with("qwen/") || model.starts_with("alibaba/qwen"))
            && let Some(first) = body
                .get_mut("messages")
                .and_then(Value::as_array_mut)
                .and_then(|messages| messages.first_mut())
            && first["role"] == "system"
            && let Some(text) = first["content"].as_str()
        {
            first["content"] =
                json!([{"type":"text","text":text,"cache_control":{"type":"ephemeral"}}]);
        }
        return;
    }
    if !request.cache.extended_retention || kind != ProviderKind::OpenAi {
        return;
    }
    let model = request.model.as_str();
    let base = model
        .get(..model.len().saturating_sub(11))
        .filter(|prefix| {
            let suffix = &model[prefix.len()..];
            suffix.len() == 11
                && suffix.bytes().enumerate().all(|(i, b)| {
                    if matches!(i, 0 | 5 | 8) {
                        b == b'-'
                    } else {
                        b.is_ascii_digit()
                    }
                })
        })
        .unwrap_or(model);
    match base {
        "gpt-5.6" | "gpt-5.6-pro" if responses => {
            body.insert("prompt_cache_options".to_owned(), json!({"ttl":"12h"}));
        }
        "gpt-5.5"
        | "gpt-5.5-pro"
        | "gpt-5.4"
        | "gpt-5.2"
        | "gpt-5.1-codex-max"
        | "gpt-5.1"
        | "gpt-5.1-codex"
        | "gpt-5.1-codex-mini"
        | "gpt-5.1-chat-latest"
        | "gpt-5"
        | "gpt-5-codex"
        | "gpt-4.1" => {
            body.insert("prompt_cache_retention".to_owned(), json!("24h"));
        }
        _ => {}
    }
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

fn effort(effort: Effort) -> Option<&'static str> {
    (effort != Effort::None).then(|| effort.name())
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
