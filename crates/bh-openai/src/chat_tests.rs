use bh_provider::{
    BlockKind, CachePlan, ProviderError, ProviderEvent, ProviderRequest, ReasoningConfig,
    ReasoningDisplay, SseEvent,
};
use bh_types::{
    ContentBlock, Effort, JsonText, Message, ModelRef, ProviderKind, ReasoningBlock, Role,
    StopReason, SystemPrompt, TextBlock, ToolCallId, ToolOrigin, ToolResultBlock, ToolResultPart,
    ToolSpec, ToolUseBlock,
};
use serde_json::{Value, json};

use crate::{
    OpenAiConfig, OpenAiProtocol, OpenAiProvider, chat_capabilities,
    chat_stream::ChatDecoder,
    stream::{Decode, Item},
};

use bh_types::ReasoningStyle;

#[test]
fn a_compatible_provider_reports_tools_for_any_chat_model() {
    use bh_provider::Provider;

    let compatible = provider();
    assert!(compatible.capabilities("glm-5.3").tools);
    assert!(compatible.capabilities("qwen3-coder").tools);

    let mut config = OpenAiConfig::api_key("test-key");
    config.protocol = OpenAiProtocol::Chat;
    config.base_url = "http://127.0.0.1:1/v1".to_owned();
    config.kind = ProviderKind::OpenAi;
    config.origin = Some("http://127.0.0.1:1".to_owned());
    let native = OpenAiProvider::new(&config).unwrap();
    assert!(!native.capabilities("glm-5.3").tools);
}

#[test]
fn the_chat_route_reports_tools_only_for_a_known_tool_capable_model() {
    assert!(chat_capabilities("gpt-4o", &ReasoningStyle::None).tools);
    assert!(chat_capabilities("gpt-5-codex", &ReasoningStyle::None).tools);
    assert!(!chat_capabilities("text-embedding-3-large", &ReasoningStyle::None).tools);
    assert!(!chat_capabilities("o1-mini", &ReasoningStyle::None).tools);
}

#[test]
fn a_cache_key_is_sent_to_native_and_opted_in_compatible_endpoints() {
    let mut config = OpenAiConfig::api_key("test-key");
    config.protocol = OpenAiProtocol::Chat;
    config.base_url = "http://127.0.0.1:1/v1".to_owned();
    config.kind = ProviderKind::OpenAi;
    let native = OpenAiProvider::new(&config).unwrap();
    let mut cache_request = request(vec![message(Role::User, vec![text("hi")])]);
    cache_request.cache.key = Some("bh:abc".to_owned());
    let body: Value = serde_json::from_slice(&native.encode(&cache_request).unwrap()).unwrap();
    assert_eq!(body["prompt_cache_key"], "bh:abc");
    let compatible: Value =
        serde_json::from_slice(&provider().encode(&cache_request).unwrap()).unwrap();
    assert_eq!(compatible["prompt_cache_key"], "bh:abc");
    cache_request.cache.key = None;
    let without: Value =
        serde_json::from_slice(&provider().encode(&cache_request).unwrap()).unwrap();
    assert!(without.get("prompt_cache_key").is_none());
}

#[test]
fn a_provider_override_keeps_the_tool_rule_of_the_model() {
    use bh_provider::Provider;

    let mut config = OpenAiConfig::api_key("test-key");
    config.protocol = OpenAiProtocol::Chat;
    config.base_url = "http://127.0.0.1:1/v1".to_owned();
    config.kind = ProviderKind::Compatible;
    config.origin = Some("http://127.0.0.1:1".to_owned());
    let mut base = bh_openai_test_capabilities();
    base.tools = false;
    config.capabilities_override = Some(base);
    let provider = OpenAiProvider::new(&config).unwrap();
    assert!(provider.capabilities("gpt-4o").tools);
    assert!(provider.capabilities("glm-5.3").tools);
    assert_eq!(
        provider.capabilities("gpt-4o").context_window,
        Some(200_000)
    );
}

fn bh_openai_test_capabilities() -> bh_provider::ProviderCapabilities {
    let mut capabilities = crate::capabilities_for("gpt-4o");
    capabilities.context_window = Some(200_000);
    capabilities.tools = false;
    capabilities
}

pub(super) fn request(messages: Vec<Message>) -> ProviderRequest {
    ProviderRequest {
        model: "model".to_owned(),
        system: SystemPrompt::default(),
        messages,
        tools: vec![ToolSpec {
            name: "read_file".to_owned(),
            description: "Read a project file.".to_owned(),
            input_schema: serde_json::value::to_raw_value(&json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"],
                "additionalProperties": false
            }))
            .unwrap(),
            origin: ToolOrigin::Builtin,
        }],
        max_output_tokens: 100,
        reasoning: ReasoningConfig {
            effort: Effort::None,
            display: ReasoningDisplay::Summarized,
        },
        cache: CachePlan::default(),
    }
}

fn provider() -> OpenAiProvider {
    let mut config = OpenAiConfig::api_key("test-key");
    config.protocol = OpenAiProtocol::Chat;
    config.base_url = "http://127.0.0.1:1/v1".to_owned();
    config.kind = ProviderKind::Compatible;
    config.origin = Some("http://127.0.0.1:1".to_owned());
    config.reasoning_delta_fields = vec!["reasoning_content".to_owned()];
    OpenAiProvider::new(&config).unwrap()
}

fn encoded(messages: Vec<Message>) -> Value {
    serde_json::from_slice(&provider().encode(&request(messages)).unwrap()).unwrap()
}

pub(super) fn message(role: Role, blocks: Vec<ContentBlock>) -> Message {
    Message {
        role,
        blocks,
        origin: None,
    }
}

fn text(value: &str) -> ContentBlock {
    ContentBlock::Text(TextBlock {
        text: value.to_owned(),
    })
}

pub(super) fn call(id: &str, arguments: &str) -> ContentBlock {
    ContentBlock::ToolUse(ToolUseBlock {
        call_id: ToolCallId::new(id),
        name: "read_file".to_owned(),
        arguments: JsonText::new(arguments.to_owned()).unwrap(),
        provider_item_id: None,
    })
}

pub(super) fn result(id: &str, value: &str) -> ContentBlock {
    ContentBlock::ToolResult(ToolResultBlock {
        call_id: ToolCallId::new(id),
        content: vec![ToolResultPart::Text {
            text: value.to_owned(),
        }],
        is_error: false,
    })
}

fn decoder() -> ChatDecoder {
    ChatDecoder::new(
        "model".to_owned(),
        vec!["reasoning_content".to_owned()],
        ProviderKind::Compatible,
        Some("origin".to_owned()),
    )
}

fn feed(decoder: &mut ChatDecoder, value: &Value) -> Vec<Item> {
    decoder.decode(&SseEvent {
        event: "message".to_owned(),
        data: value.to_string(),
    })
}

fn delta(decoder: &mut ChatDecoder, value: &Value) -> Vec<Item> {
    feed(decoder, &json!({ "choices": [{ "delta": value }] }))
}

fn finish(decoder: &mut ChatDecoder) -> Vec<Item> {
    let mut events = feed(
        decoder,
        &json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }),
    );
    events.extend(decoder.end_of_stream());
    events
}

fn completed_calls(events: &[Item]) -> Vec<&ToolUseBlock> {
    events
        .iter()
        .filter_map(|event| match event {
            Ok(ProviderEvent::BlockDone {
                block: ContentBlock::ToolUse(call),
                ..
            }) => Some(call),
            _ => None,
        })
        .collect()
}

#[test]
fn chat_requests_include_native_function_definitions() {
    let body = encoded(Vec::new());
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["function"]["name"], "read_file");
    assert_eq!(
        body["tools"][0]["function"]["parameters"]["required"],
        json!(["path"])
    );
    assert_eq!(body["tool_choice"], "auto");
}

#[test]
fn assistant_tool_calls_and_tool_results_survive_the_next_request() {
    let body = encoded(vec![
        message(
            Role::Assistant,
            vec![
                text("I will read it."),
                call("a", "{\"path\":\"one\"}"),
                call("b", "{}"),
            ],
        ),
        message(
            Role::User,
            vec![result("a", "contents"), result("b", "other")],
        ),
    ]);
    assert_eq!(body["messages"][0]["content"], "I will read it.");
    assert_eq!(body["messages"][0]["tool_calls"][0]["id"], "a");
    assert_eq!(
        body["messages"][0]["tool_calls"][0]["function"]["arguments"],
        "{\"path\":\"one\"}"
    );
    assert_eq!(
        body["messages"][1],
        json!({ "role": "tool", "tool_call_id": "a", "content": "contents" })
    );
    assert_eq!(
        body["messages"][2],
        json!({ "role": "tool", "tool_call_id": "b", "content": "other" })
    );
}

#[test]
fn a_tool_only_assistant_message_is_not_dropped() {
    let body = encoded(vec![message(Role::Assistant, vec![call("a", "{}")])]);
    assert_eq!(body["messages"][0]["role"], "assistant");
    assert_eq!(body["messages"][0]["tool_calls"][0]["id"], "a");
}

#[test]
fn user_text_keeps_its_position_around_tool_results() {
    let body = encoded(vec![message(
        Role::User,
        vec![text("before"), result("a", "output"), text("after")],
    )]);
    assert_eq!(
        body["messages"],
        json!([
            { "role": "user", "content": "before" },
            { "role": "tool", "tool_call_id": "a", "content": "output" },
            { "role": "user", "content": "after" }
        ])
    );
}

#[test]
fn chat_reasoning_replays_only_to_its_original_provider_and_origin() {
    for (kind, origin, model, retained) in [
        (
            ProviderKind::Compatible,
            Some("http://127.0.0.1:1/v1/chat/completions"),
            "model",
            true,
        ),
        (ProviderKind::Compatible, Some("other"), "model", false),
        (
            ProviderKind::Anthropic,
            Some("http://127.0.0.1:1/v1/chat/completions"),
            "model",
            false,
        ),
        (ProviderKind::Compatible, None, "model", false),
        (
            ProviderKind::Compatible,
            Some("http://127.0.0.1:1/v1/chat/completions"),
            "different-model",
            false,
        ),
    ] {
        let mut assistant = message(
            Role::Assistant,
            vec![
                ContentBlock::Reasoning(ReasoningBlock {
                    provider: kind,
                    origin: origin.map(str::to_owned),
                    raw: serde_json::value::to_raw_value(
                        &json!({ "field": "reasoning_content", "text": "reason" }),
                    )
                    .unwrap(),
                    summary: Some("reason".to_owned()),
                }),
                call("a", "{}"),
            ],
        );
        assistant.origin = Some(ModelRef {
            provider: ProviderKind::Compatible,
            model: model.to_owned(),
        });
        let body = encoded(vec![assistant]);
        assert_eq!(
            body["messages"][0].get("reasoning_content").is_some(),
            retained
        );
    }
}

#[test]
fn parallel_chat_calls_keep_separate_argument_fragments_and_ids() {
    let mut decoder = decoder();
    let mut events = delta(
        &mut decoder,
        &json!({ "content": "Reading.", "reasoning_content": "Plan.", "tool_calls": [
        { "index": 1, "id": "b", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":" } },
        { "index": 0, "id": "a", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":\"o" } }
    ] }),
    );
    events.extend(delta(
        &mut decoder,
        &json!({ "tool_calls": [
        { "index": 0, "function": { "arguments": "ne\"}" } },
        { "index": 1, "function": { "arguments": "\"two\"}" } }
    ] }),
    ));
    events.extend(finish(&mut decoder));
    let calls = completed_calls(&events);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].call_id.as_str(), "a");
    assert_eq!(calls[0].arguments.as_str(), "{\"path\":\"one\"}");
    assert_eq!(calls[1].call_id.as_str(), "b");
    assert_eq!(calls[1].arguments.as_str(), "{\"path\":\"two\"}");
    assert!(events.iter().any(|event| matches!(event, Ok(ProviderEvent::ToolArgumentsDelta { index: 2, fragment }) if fragment == "ne\"}")));
    assert!(events.iter().any(|event| matches!(
        event,
        Ok(ProviderEvent::MessageStop {
            stop_reason: StopReason::ToolUse,
            ..
        })
    )));
    assert!(events.iter().all(Result::is_ok));
    assert_eq!(decoder.end_of_stream().len(), 0);
}

#[test]
fn incomplete_or_invalid_chat_calls_never_become_executable() {
    for value in [
        json!({ "index": 0, "function": { "name": "read_file", "arguments": "{}" } }),
        json!({ "index": 0, "id": "a", "function": { "arguments": "{}" } }),
        json!({ "index": 0, "id": "a", "function": { "name": "read_file", "arguments": "{bad}" } }),
        json!({ "index": 0, "id": "a", "function": { "name": "read_file", "arguments": "[]" } }),
        json!({ "index": 0, "id": "a", "type": "custom", "function": { "name": "read_file", "arguments": "{}" } }),
        json!({ "index": 100, "id": "a", "function": { "name": "read_file", "arguments": "{}" } }),
        json!({ "index": -1, "id": "a", "function": { "name": "read_file", "arguments": "{}" } }),
    ] {
        let mut decoder = decoder();
        let mut events = delta(&mut decoder, &json!({ "tool_calls": [value] }));
        events.extend(finish(&mut decoder));
        assert_eq!(completed_calls(&events).len(), 0);
        assert!(events.iter().any(Result::is_err));
    }
}

#[test]
fn duplicate_chat_call_ids_are_rejected() {
    let mut decoder = decoder();
    let mut events = delta(
        &mut decoder,
        &json!({ "tool_calls": [
        { "index": 0, "id": "same", "function": { "name": "read_file", "arguments": "{}" } },
        { "index": 1, "id": "same", "function": { "name": "read_file", "arguments": "{}" } }
    ] }),
    );
    events.extend(finish(&mut decoder));
    assert_eq!(completed_calls(&events).len(), 0);
    assert!(events.iter().any(Result::is_err));
}

#[test]
fn chat_tool_buffers_reject_oversized_fragments() {
    let mut decoder = decoder();
    let events = delta(
        &mut decoder,
        &json!({ "tool_calls": [{
        "index": 0, "id": "a", "function": { "name": "read_file", "arguments": "x".repeat(1024 * 1024 + 1) }
    }] }),
    );
    assert!(events.iter().any(Result::is_err));
    assert_eq!(completed_calls(&events).len(), 0);
}

#[test]
fn chat_tool_stream_without_a_finish_marker_is_truncated() {
    let mut decoder = decoder();
    delta(
        &mut decoder,
        &json!({ "tool_calls": [{
        "index": 0, "id": "a", "function": { "name": "read_file", "arguments": "{" }
    }] }),
    );
    assert!(
        decoder
            .end_of_stream()
            .iter()
            .any(|event| matches!(event, Err(ProviderError::TruncatedStream)))
    );
}

#[test]
fn finish_reason_without_the_promised_calls_is_a_protocol_error() {
    let mut decoder = decoder();
    let events = finish(&mut decoder);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Err(ProviderError::Protocol { .. })))
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Ok(ProviderEvent::MessageStop { .. })))
    );
}

#[test]
fn chat_usage_counts_cached_input_once() {
    let mut decoder = decoder();
    feed(
        &mut decoder,
        &json!({ "usage": { "prompt_tokens": 100, "completion_tokens": 12, "prompt_tokens_details": { "cached_tokens": 60 } } }),
    );
    feed(
        &mut decoder,
        &json!({ "choices": [{ "finish_reason": "stop", "delta": { "content": "answer" } }] }),
    );
    let events = decoder.end_of_stream();
    let usage = events
        .iter()
        .find_map(|event| match event {
            Ok(ProviderEvent::MessageStop { usage, .. }) => Some(*usage),
            _ => None,
        })
        .unwrap();
    assert_eq!(usage.input_tokens, 40);
    assert_eq!(usage.cache_read_tokens, 60);
    assert_eq!(usage.total_input(), 100);
}

#[test]
fn compatible_cache_hit_tokens_are_understood() {
    let mut decoder = decoder();
    feed(
        &mut decoder,
        &json!({ "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 12,
            "prompt_cache_hit_tokens": 60,
            "prompt_cache_miss_tokens": 40
        } }),
    );
    feed(
        &mut decoder,
        &json!({ "choices": [{ "finish_reason": "stop", "delta": { "content": "answer" } }] }),
    );
    let events = decoder.end_of_stream();
    let usage = events
        .iter()
        .find_map(|event| match event {
            Ok(ProviderEvent::MessageStop { usage, .. }) => Some(*usage),
            _ => None,
        })
        .unwrap();
    assert_eq!(usage.input_tokens, 40);
    assert_eq!(usage.cache_read_tokens, 60);
    assert_eq!(usage.total_input(), 100);
}

#[test]
fn chat_usage_reports_cache_writes_without_double_counting() {
    let mut decoder = decoder();
    feed(
        &mut decoder,
        &json!({ "usage": { "prompt_tokens": 100, "completion_tokens": 12, "prompt_tokens_details": {
            "cached_tokens": 30,
            "cache_write_tokens": 50,
            "cache_write_tokens_details": { "ttl_30m_tokens": 20, "ttl_12h_tokens": 30 }
        } } }),
    );
    feed(
        &mut decoder,
        &json!({ "choices": [{ "finish_reason": "stop", "delta": { "content": "answer" } }] }),
    );
    let events = decoder.end_of_stream();
    let usage = events
        .iter()
        .find_map(|event| match event {
            Ok(ProviderEvent::MessageStop { usage, .. }) => Some(*usage),
            _ => None,
        })
        .unwrap();
    assert_eq!(usage.input_tokens, 20);
    assert_eq!(usage.cache_read_tokens, 30);
    assert_eq!(usage.cache_write_5m_tokens, 20);
    assert_eq!(usage.cache_write_1h_tokens, 30);
    assert_eq!(usage.total_input(), 100);
}

#[test]
fn structured_reasoning_is_replayed_only_for_the_same_model() {
    let mut config = OpenAiConfig::api_key("test-key");
    config.protocol = OpenAiProtocol::Chat;
    config.reasoning_delta_fields = vec!["reasoning".into(), "reasoning_details".into()];
    let provider = OpenAiProvider::new(&config).unwrap();
    let mut decoder = ChatDecoder::new(
        "model".into(),
        config.reasoning_delta_fields,
        ProviderKind::OpenAi,
        provider.origin.clone(),
    );
    let details = json!([{"type":"reasoning.encrypted","data":"opaque","index":0},{"type":"reasoning.summary","summary":"Done","index":1}]);
    let mut events = delta(
        &mut decoder,
        &json!({"reasoning_details":details,"reasoning":"Done","content":"Answer"}),
    );
    events.extend(finish_with(&mut decoder, "stop"));
    let blocks = events
        .into_iter()
        .filter_map(|event| match event.unwrap() {
            ProviderEvent::BlockDone { block, .. } => Some(block),
            _ => None,
        })
        .collect();
    let mut req = request(vec![message(Role::Assistant, blocks)]);
    let encoded: Value = serde_json::from_slice(&provider.encode(&req).unwrap()).unwrap();
    assert_eq!(encoded["messages"][0]["reasoning_details"], details);
    req.model = "another".into();
    let other: Value = serde_json::from_slice(&provider.encode(&req).unwrap()).unwrap();
    assert!(other["messages"][0].get("reasoning_details").is_none());
}

#[test]
fn reasoning_without_an_explicit_origin_is_bound_to_the_endpoint_and_model() {
    let mut config = OpenAiConfig::api_key("test-key");
    config.protocol = OpenAiProtocol::Chat;
    config.base_url = "http://127.0.0.1:1/v1".to_owned();
    config.reasoning_delta_fields = vec!["reasoning_content".to_owned()];
    let source = OpenAiProvider::new(&config).unwrap();
    let mut decoder = ChatDecoder::new(
        "model".to_owned(),
        config.reasoning_delta_fields.clone(),
        ProviderKind::OpenAi,
        source.origin.clone(),
    );
    let mut events = delta(
        &mut decoder,
        &json!({ "reasoning_content": "private reasoning", "content": "answer" }),
    );
    events.extend(finish_with(&mut decoder, "stop"));
    let blocks = events
        .into_iter()
        .filter_map(|event| match event.unwrap() {
            ProviderEvent::BlockDone { block, .. } => Some(block),
            _ => None,
        })
        .collect();
    let mut request = request(vec![message(Role::Assistant, blocks)]);
    let same: Value = serde_json::from_slice(&source.encode(&request).unwrap()).unwrap();
    assert_eq!(
        same["messages"][0]["reasoning_content"],
        "private reasoning"
    );
    config.base_url = "http://127.0.0.1:2/v1".to_owned();
    let other = OpenAiProvider::new(&config).unwrap();
    let foreign: Value = serde_json::from_slice(&other.encode(&request).unwrap()).unwrap();
    assert!(foreign["messages"][0].get("reasoning_content").is_none());
    request.model = "other-model".to_owned();
    let changed_model: Value = serde_json::from_slice(&source.encode(&request).unwrap()).unwrap();
    assert!(
        changed_model["messages"][0]
            .get("reasoning_content")
            .is_none()
    );
}

#[test]
fn chat_tool_identifiers_are_bounded_and_cannot_change_mid_call() {
    for value in [
        json!({ "index": 0, "id": "a".repeat(257), "function": { "name": "read_file", "arguments": "{}" } }),
        json!({ "index": 0, "id": "a", "function": { "name": "n".repeat(257), "arguments": "{}" } }),
        json!({ "index": 0, "id": "a\n", "function": { "name": "read_file", "arguments": "{}" } }),
        json!({ "index": 0, "id": 1, "function": { "name": "read_file", "arguments": "{}" } }),
    ] {
        let mut decoder = decoder();
        let events = delta(&mut decoder, &json!({ "tool_calls": [value] }));
        assert!(events.iter().any(Result::is_err));
    }
    let mut decoder = decoder();
    delta(
        &mut decoder,
        &json!({ "tool_calls": [{ "index": 0, "id": "a", "function": { "name": "read_file", "arguments": "{" } }] }),
    );
    let events = delta(
        &mut decoder,
        &json!({ "tool_calls": [{ "index": 0, "id": "changed" }] }),
    );
    assert!(events.iter().any(Result::is_err));
}

#[test]
fn a_forged_configured_replay_origin_is_rejected() {
    let mut config = OpenAiConfig::api_key("test-key");
    config.protocol = OpenAiProtocol::Chat;
    config.base_url = "http://127.0.0.1:1/v1".to_owned();
    config.origin = Some("https://different.example".to_owned());
    assert!(OpenAiProvider::new(&config).is_err());
}

#[test]
fn chat_total_argument_buffers_are_bounded_across_parallel_calls() {
    let mut decoder = decoder();
    for index in 0..4 {
        let events = delta(
            &mut decoder,
            &json!({ "tool_calls": [{ "index": index, "id": format!("call-{index}"), "function": { "name": "read_file", "arguments": "x".repeat(1024 * 1024) } }] }),
        );
        assert!(events.iter().all(Result::is_ok));
    }
    let events = delta(
        &mut decoder,
        &json!({ "tool_calls": [{ "index": 4, "id": "overflow", "function": { "name": "read_file", "arguments": "x" } }] }),
    );
    assert!(events.iter().any(Result::is_err));
}

fn malformed(events: &[Item]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            Err(ProviderError::MalformedToolArguments { call_id, .. }) => Some(call_id.as_str()),
            _ => None,
        })
        .collect()
}

fn stop_of(events: &[Item]) -> Option<StopReason> {
    events.iter().find_map(|event| match event {
        Ok(ProviderEvent::MessageStop { stop_reason, .. }) => Some(*stop_reason),
        _ => None,
    })
}

fn finish_with(decoder: &mut ChatDecoder, reason: &str) -> Vec<Item> {
    let mut events = feed(
        decoder,
        &json!({ "choices": [{ "delta": {}, "finish_reason": reason }] }),
    );
    events.extend(decoder.end_of_stream());
    events
}

fn done_marker(decoder: &mut ChatDecoder) -> Vec<Item> {
    decoder.decode(&SseEvent {
        event: "message".to_owned(),
        data: "[DONE]".to_owned(),
    })
}

fn tool_delta(index: u32, id: &str, arguments: &str) -> Value {
    json!({ "tool_calls": [{ "index": index, "id": id, "type": "function", "function": { "name": "read_file", "arguments": arguments } }] })
}

#[test]
fn an_unreadable_chunk_during_a_call_ends_the_stream_without_a_call() {
    let mut decoder = decoder();
    let mut events = delta(&mut decoder, &tool_delta(0, "a", "{\"path\":\"/"));
    events.extend(decoder.decode(&SseEvent {
        event: "message".to_owned(),
        data: "{\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"tmp/x".to_owned(),
    }));
    events.extend(delta(
        &mut decoder,
        &json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "\"}" } }] }),
    ));
    events.extend(finish(&mut decoder));
    assert_eq!(completed_calls(&events).len(), 0);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Err(ProviderError::Protocol { .. })))
    );
    assert!(stop_of(&events).is_none());
}

#[test]
fn an_unreadable_chunk_outside_a_call_is_only_a_warning() {
    let mut decoder = decoder();
    let events = decoder.decode(&SseEvent {
        event: "message".to_owned(),
        data: "{broken".to_owned(),
    });
    assert!(matches!(
        events.as_slice(),
        [Ok(ProviderEvent::Warning { .. })]
    ));
}

#[test]
fn empty_chat_arguments_become_an_empty_object() {
    let mut decoder = decoder();
    let mut events = delta(&mut decoder, &tool_delta(0, "a", ""));
    events.extend(delta(&mut decoder, &tool_delta(1, "b", "  ")));
    events.extend(finish(&mut decoder));
    let calls = completed_calls(&events);
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|call| call.arguments.as_str() == "{}"));
}

#[test]
fn malformed_chat_arguments_are_reported_without_losing_parallel_calls() {
    for bad in ["{bad", "[]", "\"text\""] {
        let mut decoder = decoder();
        let mut events = delta(&mut decoder, &tool_delta(0, "a", "{\"path\":\"one\"}"));
        events.extend(delta(&mut decoder, &tool_delta(1, "b", bad)));
        events.extend(finish(&mut decoder));
        let calls = completed_calls(&events);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].call_id.as_str(), "a");
        assert_eq!(malformed(&events), ["b"]);
        assert_eq!(stop_of(&events), Some(StopReason::ToolUse));
    }
}

#[test]
fn complete_calls_with_a_stop_finish_reason_are_tool_use() {
    let mut decoder = decoder();
    let mut events = delta(&mut decoder, &tool_delta(0, "a", "{}"));
    events.extend(finish_with(&mut decoder, "stop"));
    assert_eq!(completed_calls(&events).len(), 1);
    assert_eq!(stop_of(&events), Some(StopReason::ToolUse));
    assert!(events.iter().all(Result::is_ok));
}

#[test]
fn calls_cut_off_by_the_length_limit_are_never_executable() {
    let mut decoder = decoder();
    let mut events = delta(&mut decoder, &json!({ "content": "partial" }));
    events.extend(delta(&mut decoder, &tool_delta(0, "a", "{\"path\":")));
    events.extend(finish_with(&mut decoder, "length"));
    assert_eq!(completed_calls(&events).len(), 0);
    assert_eq!(stop_of(&events), Some(StopReason::MaxTokens));
    assert!(events.iter().all(Result::is_ok));
    assert!(events.iter().any(|event| matches!(
        event,
        Ok(ProviderEvent::BlockDone {
            block: ContentBlock::Text(_),
            ..
        })
    )));
}

#[test]
fn a_done_marker_without_a_finish_reason_completes_whole_calls() {
    let mut whole = decoder();
    let mut events = delta(&mut whole, &tool_delta(0, "a", "{}"));
    events.extend(done_marker(&mut whole));
    assert_eq!(completed_calls(&events).len(), 1);
    assert_eq!(stop_of(&events), Some(StopReason::ToolUse));
    let mut partial = decoder();
    let mut events = delta(&mut partial, &tool_delta(0, "a", "{\"path\":"));
    events.extend(done_marker(&mut partial));
    assert_eq!(completed_calls(&events).len(), 0);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Err(ProviderError::TruncatedStream)))
    );
}

#[test]
fn a_done_marker_without_a_finish_reason_keeps_the_content_and_ends_the_turn() {
    let mut decoder = decoder();
    let mut events = delta(&mut decoder, &json!({ "reasoning_content": "think" }));
    events.extend(delta(&mut decoder, &json!({ "content": "hello" })));
    events.extend(done_marker(&mut decoder));
    events.extend(decoder.end_of_stream());
    assert!(events.iter().any(|event| matches!(
        event,
        Ok(ProviderEvent::BlockDone { block: ContentBlock::Text(text), .. }) if text.text == "hello"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        Ok(ProviderEvent::BlockDone { block: ContentBlock::Reasoning(block), .. })
            if block.summary.as_deref() == Some("think")
    )));
    assert_eq!(stop_of(&events), Some(StopReason::EndTurn));
    assert!(events.iter().all(Result::is_ok));
}

#[test]
fn an_empty_stop_stream_still_ends_the_turn() {
    let mut decoder = decoder();
    let events = finish_with(&mut decoder, "stop");
    assert_eq!(stop_of(&events), Some(StopReason::EndTurn));
    assert!(events.iter().all(Result::is_ok));
}

#[test]
fn a_stream_that_ends_with_nothing_received_stays_silent() {
    let mut decoder = decoder();
    assert!(decoder.end_of_stream().is_empty());
}

#[test]
fn a_repeated_finish_reports_the_message_once() {
    let mut decoder = decoder();
    let mut events = delta(&mut decoder, &tool_delta(0, "a", "{}"));
    events.extend(feed(
        &mut decoder,
        &json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }),
    ));
    events.extend(feed(
        &mut decoder,
        &json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }),
    ));
    events.extend(done_marker(&mut decoder));
    events.extend(done_marker(&mut decoder));
    events.extend(decoder.end_of_stream());
    assert_eq!(completed_calls(&events).len(), 1);
    let stops = events
        .iter()
        .filter(|event| matches!(event, Ok(ProviderEvent::MessageStop { .. })))
        .count();
    assert_eq!(stops, 1);
}

#[test]
fn arguments_that_arrive_before_the_call_identity_follow_its_start() {
    let mut decoder = decoder();
    let mut events = delta(
        &mut decoder,
        &json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "{\"path\":" } }] }),
    );
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, Ok(ProviderEvent::ToolArgumentsDelta { .. })))
    );
    events.extend(delta(
        &mut decoder,
        &json!({ "tool_calls": [{ "index": 0, "id": "a", "function": { "name": "read_file", "arguments": "\"one\"}" } }] }),
    ));
    let start = events
        .iter()
        .position(|event| {
            matches!(
                event,
                Ok(ProviderEvent::BlockStart {
                    kind: BlockKind::ToolUse { .. },
                    ..
                })
            )
        })
        .unwrap();
    let fragments: Vec<&str> = events
        .iter()
        .enumerate()
        .filter_map(|(position, event)| match event {
            Ok(ProviderEvent::ToolArgumentsDelta { fragment, .. }) => {
                assert!(position > start);
                Some(fragment.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(fragments.concat(), "{\"path\":\"one\"}");
    events.extend(finish(&mut decoder));
    assert_eq!(
        completed_calls(&events)[0].arguments.as_str(),
        "{\"path\":\"one\"}"
    );
}

#[test]
fn a_reasoning_only_assistant_message_is_not_sent() {
    let mut assistant = message(
        Role::Assistant,
        vec![ContentBlock::Reasoning(ReasoningBlock {
            provider: ProviderKind::Compatible,
            origin: Some("http://127.0.0.1:1/v1/chat/completions".to_owned()),
            raw: serde_json::value::to_raw_value(
                &json!({ "field": "reasoning_content", "text": "reason", "model": "model" }),
            )
            .unwrap(),
            summary: Some("reason".to_owned()),
        })],
    );
    assistant.origin = Some(ModelRef {
        provider: ProviderKind::Compatible,
        model: "model".to_owned(),
    });
    let body = encoded(vec![assistant]);
    assert_eq!(body["messages"], json!([]));
}

#[test]
fn error_tool_results_are_marked_in_their_content() {
    let mut failed = result("a", "no such file");
    if let ContentBlock::ToolResult(block) = &mut failed {
        block.is_error = true;
    }
    let body = encoded(vec![message(Role::User, vec![failed, result("b", "fine")])]);
    assert_eq!(body["messages"][0]["content"], "Error: no such file");
    assert_eq!(body["messages"][1]["content"], "fine");
}

#[test]
fn legacy_reasoning_bound_to_the_endpoint_origin_is_replayed() {
    for (origin, retained) in [("http://127.0.0.1:1", true), ("http://127.0.0.1:2", false)] {
        let mut assistant = message(
            Role::Assistant,
            vec![
                ContentBlock::Reasoning(ReasoningBlock {
                    provider: ProviderKind::Compatible,
                    origin: Some(origin.to_owned()),
                    raw: serde_json::value::to_raw_value(
                        &json!({ "field": "reasoning_content", "text": "reason" }),
                    )
                    .unwrap(),
                    summary: Some("reason".to_owned()),
                }),
                call("a", "{}"),
            ],
        );
        assistant.origin = Some(ModelRef {
            provider: ProviderKind::Compatible,
            model: "model".to_owned(),
        });
        let body = encoded(vec![assistant.clone()]);
        assert_eq!(
            body["messages"][0].get("reasoning_content").is_some(),
            retained
        );
        assistant.origin = None;
        let body = encoded(vec![assistant]);
        assert!(body["messages"][0].get("reasoning_content").is_none());
    }
}

fn encoded_with(style: &ReasoningStyle, effort: Effort) -> Value {
    let mut request = request(Vec::new());
    request.reasoning.effort = effort;
    let bytes = crate::chat_body::encode(
        &request,
        style,
        crate::TokenLimitField::MaxTokens,
        ProviderKind::Compatible,
        None,
        &[],
    )
    .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn gateways_disable_reasoning_explicitly_at_the_chat_endpoint() {
    let encode = |endpoint, style, effort| {
        let mut req = request(Vec::new());
        req.reasoning.effort = effort;
        let bytes = crate::chat_body::encode(
            &req,
            &style,
            crate::TokenLimitField::MaxTokens,
            ProviderKind::Compatible,
            Some(endpoint),
            &[],
        )
        .unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };
    for endpoint in [
        "https://ai-gateway.vercel.sh/v1/chat/completions",
        "https://openrouter.ai/api/v1/chat/completions",
    ] {
        for effort in [Effort::None, Effort::Low, Effort::High, Effort::Max] {
            let body = encode(
                endpoint,
                ReasoningStyle::NestedEffort("reasoning.effort".into()),
                effort,
            );
            assert_eq!(body["reasoning"]["effort"], effort.name());
        }
    }
    let field = ReasoningStyle::EffortField("reasoning_effort".into());
    let endpoint = "https://api.refuseless.com/v1/chat/completions";
    let off = encode(endpoint, field.clone(), Effort::None);
    assert_eq!(off["reasoning_effort"], "none");
    let endpoint = "https://api.deepseek.com/v1/chat/completions";
    let off = encode(endpoint, field.clone(), Effort::None);
    assert_eq!(off["thinking"]["type"], "disabled");
    assert!(off.get("reasoning_effort").is_none());
    let on = encode(endpoint, field, Effort::Max);
    assert_eq!(on["thinking"]["type"], "enabled");
    assert_eq!(on["reasoning_effort"], "max");
}

#[test]
fn an_effort_field_carries_the_exact_level_the_model_advertises() {
    let style = ReasoningStyle::EffortField("reasoning_effort".to_owned());
    for (effort, name) in [
        (Effort::Minimal, "minimal"),
        (Effort::Low, "low"),
        (Effort::High, "high"),
        (Effort::Xhigh, "xhigh"),
        (Effort::Max, "max"),
    ] {
        assert_eq!(encoded_with(&style, effort)["reasoning_effort"], name);
    }
}

#[test]
fn a_nested_effort_carries_max_and_no_effort_omits_the_field() {
    let style = ReasoningStyle::NestedEffort("reasoning.effort".to_owned());
    assert_eq!(
        encoded_with(&style, Effort::Max)["reasoning"]["effort"],
        "max"
    );
    assert!(
        encoded_with(&style, Effort::None)
            .get("reasoning")
            .is_none()
    );
}

fn event_names(events: &[Item]) -> Vec<String> {
    events
        .iter()
        .map(|event| match event.as_ref().unwrap() {
            ProviderEvent::BlockStart { index, .. } => format!("start:{index}"),
            ProviderEvent::BlockDone { index, .. } => format!("done:{index}"),
            ProviderEvent::ReasoningSummaryDelta { index, .. } => format!("reasoning:{index}"),
            ProviderEvent::TextDelta { index, .. } => format!("text:{index}"),
            ProviderEvent::ToolArgumentsDelta { index, .. } => format!("arguments:{index}"),
            ProviderEvent::MessageStop { .. } => "stop".to_owned(),
            _ => "other".to_owned(),
        })
        .filter(|name| name != "other")
        .collect()
}

#[test]
fn reasoning_closes_before_the_answer_text_starts() {
    let mut decoder = decoder();
    let mut events = delta(&mut decoder, &json!({ "reasoning_content": "think " }));
    events.extend(delta(&mut decoder, &json!({ "reasoning_content": "more" })));
    events.extend(delta(&mut decoder, &json!({ "content": "answer" })));
    events.extend(delta(&mut decoder, &json!({ "content": " text" })));
    events.extend(finish_with(&mut decoder, "stop"));
    assert_eq!(
        event_names(&events),
        [
            "start:0",
            "reasoning:0",
            "reasoning:0",
            "done:0",
            "start:1",
            "text:1",
            "text:1",
            "done:1",
            "stop"
        ]
    );
    let reasoning = events
        .iter()
        .find_map(|event| match event.as_ref().unwrap() {
            ProviderEvent::BlockDone {
                block: ContentBlock::Reasoning(block),
                ..
            } => Some(block),
            _ => None,
        })
        .unwrap();
    assert_eq!(reasoning.summary.as_deref(), Some("think more"));
}

#[test]
fn reasoning_closes_before_the_first_tool_call_starts() {
    let mut decoder = decoder();
    let mut events = delta(&mut decoder, &json!({ "reasoning_content": "plan" }));
    events.extend(delta(&mut decoder, &tool_delta(0, "call-1", "{}")));
    events.extend(finish(&mut decoder));
    assert_eq!(
        event_names(&events),
        [
            "start:0",
            "reasoning:0",
            "done:0",
            "start:2",
            "arguments:2",
            "done:2",
            "stop"
        ]
    );
    assert_eq!(completed_calls(&events).len(), 1);
}

#[test]
fn reasoning_that_never_gets_an_answer_still_closes_once_at_the_end() {
    let mut decoder = decoder();
    let mut events = delta(
        &mut decoder,
        &json!({ "reasoning_content": "only thoughts" }),
    );
    events.extend(finish_with(&mut decoder, "stop"));
    assert_eq!(
        event_names(&events),
        ["start:0", "reasoning:0", "done:0", "stop"]
    );
}

#[test]
fn gateway_markers_follow_the_model_and_endpoint() {
    let mut input = request(vec![message(Role::User, vec![text("hello")])]);
    input.cache.key = Some("scope".to_owned());
    let mut config = OpenAiConfig::api_key("test-key");
    config.protocol = OpenAiProtocol::Chat;
    config.kind = ProviderKind::Compatible;
    config.base_url = "https://openrouter.ai/api/v1".to_owned();
    config.origin = Some("https://openrouter.ai".to_owned());
    let gateway = OpenAiProvider::new(&config).unwrap();
    let payload = |req: &ProviderRequest| {
        serde_json::from_slice::<Value>(&gateway.encode(req).unwrap()).unwrap()
    };
    input.model = "anthropic/model".to_owned();
    assert_eq!(payload(&input)["cache_control"]["type"], "ephemeral");
    let other: Value = serde_json::from_slice(&provider().encode(&input).unwrap()).unwrap();
    assert!(other.get("cache_control").is_none());
    input.model = "qwen/model".to_owned();
    input.system.segments = vec![bh_types::SystemSegment {
        text: "project rules".to_owned(),
        stability: bh_types::Stability::Static,
    }];
    let system = payload(&input);
    assert_eq!(
        system["messages"][0]["content"][0]["cache_control"]["type"],
        "ephemeral"
    );
    config.base_url = "https://ai-gateway.vercel.sh/v1".to_owned();
    config.origin = Some("https://ai-gateway.vercel.sh".to_owned());
    let vercel = OpenAiProvider::new(&config).unwrap();
    let encode = |req: &ProviderRequest| {
        serde_json::from_slice::<Value>(&vercel.encode(req).unwrap()).unwrap()
    };
    assert_eq!(
        encode(&input)["providerOptions"]["gateway"]["caching"],
        "auto"
    );
    input.cache.key = None;
    assert!(encode(&input).get("providerOptions").is_none());
    assert_eq!(payload(&input)["messages"][0]["content"], "project rules");
}

#[test]
fn the_cost_a_gateway_reports_is_kept_even_when_it_arrives_last() {
    let last = |chunks: &[Value]| {
        let mut decoder = decoder();
        for chunk in chunks {
            feed(&mut decoder, chunk);
        }
        decoder
            .end_of_stream()
            .iter()
            .find_map(|event| match event {
                Ok(ProviderEvent::MessageStop { usage, .. }) => Some(*usage),
                _ => None,
            })
            .unwrap()
    };
    let usage = json!({ "prompt_tokens": 100, "completion_tokens": 12 });
    let vercel = last(&[
        json!({ "choices": [{ "delta": { "content": "answer" } }], "usage": usage }),
        json!({ "choices": [{ "finish_reason": "stop", "delta": { "provider_metadata": { "gateway": { "cost": "0.0045" } } } }] }),
    ]);
    assert_eq!(
        (vercel.cost_micros, vercel.input_tokens),
        (Some(4_500), 100)
    );
    let router = last(&[
        json!({ "choices": [{ "finish_reason": "stop", "delta": { "content": "answer" } }] }),
        json!({ "choices": [{ "finish_reason": "stop", "delta": {} }], "usage": { "prompt_tokens": 100, "completion_tokens": 12, "cost": 0.002 } }),
    ]);
    assert_eq!(router.cost_micros, Some(2_000));
}
