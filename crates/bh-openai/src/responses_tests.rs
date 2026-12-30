use std::time::Duration;

use bh_provider::{Provider, ProviderError, ProviderEvent, SseEvent};
use bh_types::{
    ContentBlock, Effort, ModelRef, ProviderKind, ReasoningBlock, Role, StopReason, TextBlock,
    ToolUseBlock,
};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    OpenAiConfig, OpenAiProvider,
    chat_tests::{call, message, request, result},
    responses_stream::ResponsesDecoder,
    stream::{Deadlines, Decode, Item, provider_events},
};

const ENDPOINT: &str = "http://127.0.0.1:1/v1/responses";
const SOURCE: &str = r#"["http://127.0.0.1:1/v1/responses","model"]"#;

fn provider() -> OpenAiProvider {
    let mut config = OpenAiConfig::api_key("test-key");
    config.base_url = "http://127.0.0.1:1/v1".to_owned();
    OpenAiProvider::new(&config).unwrap()
}

fn encoded(request: &bh_provider::ProviderRequest) -> Value {
    serde_json::from_slice(&provider().encode(request).unwrap()).unwrap()
}

#[test]
fn the_responses_body_carries_the_cache_key() {
    let mut cache_request = request(vec![message(
        Role::User,
        vec![ContentBlock::Text(TextBlock {
            text: "hi".to_owned(),
        })],
    )]);
    cache_request.cache.key = Some("bh:abc".to_owned());
    let body = encoded(&cache_request);
    assert_eq!(body["prompt_cache_key"], "bh:abc");
}

fn decoder() -> ResponsesDecoder {
    ResponsesDecoder::new("model", ProviderKind::OpenAi, Some(ENDPOINT))
}

fn feed(decoder: &mut ResponsesDecoder, kind: &str, data: &Value) -> Vec<Item> {
    decoder.decode(&SseEvent {
        event: kind.to_owned(),
        data: data.to_string(),
    })
}

#[test]
fn responses_dispatch_data_only_frames_and_skip_progress() {
    let mut decoder = decoder();
    assert!(feed(&mut decoder, "response.in_progress", &json!({})).is_empty());
    let items = feed(
        &mut decoder,
        "message",
        &json!({
            "type": "response.output_text.delta", "output_index": 0, "delta": "hello"
        }),
    );
    assert!(matches!(&items[..], [Ok(ProviderEvent::TextDelta { text, .. })] if text == "hello"));
}

fn tool(id: &str, call_id: &str, arguments: &str) -> Value {
    json!({ "type": "function_call", "id": id, "call_id": call_id, "name": "read_file", "arguments": arguments })
}

fn item_event(decoder: &mut ResponsesDecoder, kind: &str, index: u32, item: Value) -> Vec<Item> {
    let mut data = json!({ "output_index": index });
    data["item"] = item;
    feed(decoder, kind, &data)
}

fn added(decoder: &mut ResponsesDecoder, index: u32, item: Value) -> Vec<Item> {
    item_event(decoder, "response.output_item.added", index, item)
}

fn delta(decoder: &mut ResponsesDecoder, index: u32, id: &str, fragment: &str) -> Vec<Item> {
    feed(
        decoder,
        "response.function_call_arguments.delta",
        &json!({ "output_index": index, "item_id": id, "delta": fragment }),
    )
}

fn done(decoder: &mut ResponsesDecoder, index: u32, item: Value) -> Vec<Item> {
    item_event(decoder, "response.output_item.done", index, item)
}

fn finish(decoder: &mut ResponsesDecoder) -> Vec<Item> {
    feed(
        decoder,
        "response.completed",
        &json!({ "response": { "status": "completed" } }),
    )
}

fn calls(events: &[Item]) -> Vec<&ToolUseBlock> {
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

fn reasoning(origin: Option<&str>, kind: ProviderKind, raw: &Value) -> ContentBlock {
    ContentBlock::Reasoning(ReasoningBlock {
        provider: kind,
        origin: origin.map(str::to_owned),
        raw: serde_json::value::to_raw_value(raw).unwrap(),
        summary: None,
    })
}

#[test]
fn responses_requests_carry_functions_and_tool_result_items_in_order() {
    let mut first = call("a", "{\"path\":\"one\"}");
    if let ContentBlock::ToolUse(call) = &mut first {
        call.provider_item_id = Some("fc_a".to_owned());
    }
    let request = request(vec![
        message(
            Role::Assistant,
            vec![
                ContentBlock::Text(TextBlock {
                    text: "Reading.".to_owned(),
                }),
                first,
                call("b", "{}"),
            ],
        ),
        message(
            Role::User,
            vec![result("a", "contents"), result("b", "other")],
        ),
    ]);
    let bytes = provider().encode(&request).unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        body["tools"],
        json!([{
            "type": "function",
            "name": "read_file",
            "description": "Read a project file.",
            "parameters": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"],
                "additionalProperties": false
            },
            "strict": false
        }])
    );
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(
        body["input"],
        json!([
            { "role": "assistant", "content": [{ "type": "output_text", "text": "Reading." }] },
            { "type": "function_call", "call_id": "a", "name": "read_file", "arguments": "{\"path\":\"one\"}" },
            { "type": "function_call", "call_id": "b", "name": "read_file", "arguments": "{}" },
            { "type": "function_call_output", "call_id": "a", "output": "contents" },
            { "type": "function_call_output", "call_id": "b", "output": "other" }
        ])
    );
    assert!(!std::str::from_utf8(&bytes).unwrap().contains("fc_a"));
    assert!(body.get("include").is_none());
}

#[test]
fn responses_request_encrypted_reasoning_only_when_reasoning_is_requested() {
    let mut request = request(Vec::new());
    request.reasoning.effort = Effort::Medium;
    let body = encoded(&request);
    assert_eq!(
        body["reasoning"],
        json!({ "effort": "medium", "summary": "auto" })
    );
    request.reasoning.display = bh_provider::ReasoningDisplay::Omitted;
    assert_eq!(encoded(&request)["reasoning"], json!({"effort":"medium"}));
    for effort in [Effort::Minimal, Effort::Xhigh, Effort::Max] {
        request.reasoning.effort = effort;
        assert_eq!(encoded(&request)["reasoning"]["effort"], effort.name());
    }
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
    assert_eq!(body["store"], false);
}

#[test]
fn responses_user_text_keeps_its_position_around_tool_outputs() {
    let body = encoded(&request(vec![message(
        Role::User,
        vec![
            ContentBlock::Text(TextBlock {
                text: "before".to_owned(),
            }),
            result("a", "output"),
            ContentBlock::Text(TextBlock {
                text: "after".to_owned(),
            }),
        ],
    )]));
    assert_eq!(
        body["input"],
        json!([
            { "role": "user", "content": [{ "type": "input_text", "text": "before" }] },
            { "type": "function_call_output", "call_id": "a", "output": "output" },
            { "role": "user", "content": [{ "type": "input_text", "text": "after" }] }
        ])
    );
}

#[test]
fn responses_rejects_non_object_call_arguments_in_history() {
    let request = request(vec![message(Role::Assistant, vec![call("a", "[]")])]);
    assert!(matches!(
        provider().encode(&request),
        Err(ProviderError::InvalidRequest { .. })
    ));
}

#[test]
fn responses_opaque_reasoning_is_replayed_only_to_its_endpoint_and_model() {
    let raw = json!({ "type": "reasoning", "id": "rs_a", "status": "completed", "encrypted_content": "opaque-value", "summary": [{ "type": "summary_text", "text": "Plan." }] });
    for (origin, kind, model, retained) in [
        (Some(SOURCE), ProviderKind::OpenAi, "model", true),
        (Some("elsewhere"), ProviderKind::OpenAi, "model", false),
        (
            Some(r#"["http://127.0.0.1:1/v1/responses","other-model"]"#),
            ProviderKind::OpenAi,
            "model",
            false,
        ),
        (Some(SOURCE), ProviderKind::Compatible, "model", false),
        (Some(SOURCE), ProviderKind::OpenAi, "other-model", false),
        (None, ProviderKind::OpenAi, "model", false),
    ] {
        let mut assistant = message(
            Role::Assistant,
            vec![reasoning(origin, kind, &raw), call("a", "{}")],
        );
        assistant.origin = Some(ModelRef {
            provider: ProviderKind::OpenAi,
            model: model.to_owned(),
        });
        let body = encoded(&request(vec![assistant]));
        let expected = if retained {
            json!([
                { "type": "reasoning", "summary": [{ "type": "summary_text", "text": "Plan." }], "encrypted_content": "opaque-value" },
                { "type": "function_call", "call_id": "a", "name": "read_file", "arguments": "{}" }
            ])
        } else {
            json!([{ "type": "function_call", "call_id": "a", "name": "read_file", "arguments": "{}" }])
        };
        assert_eq!(body["input"], expected);
    }
}

#[test]
fn responses_reasoning_without_encrypted_content_is_not_replayed() {
    let raw = json!({ "type": "reasoning", "id": "rs_a", "summary": [] });
    let body = encoded(&request(vec![message(
        Role::Assistant,
        vec![reasoning(Some(SOURCE), ProviderKind::OpenAi, &raw)],
    )]));
    assert_eq!(body["input"], json!([]));
}

#[test]
fn responses_parallel_calls_keep_item_ids_and_call_ids_distinct() {
    let mut decoder = decoder();
    let mut events = added(&mut decoder, 0, tool("fc_a", "a", ""));
    events.extend(added(&mut decoder, 1, tool("fc_b", "b", "")));
    events.extend(delta(&mut decoder, 0, "fc_a", "{\"path\":\"o"));
    events.extend(delta(&mut decoder, 1, "fc_b", "{\"path\":\"two\"}"));
    events.extend(delta(&mut decoder, 0, "fc_a", "ne\"}"));
    events.extend(done(
        &mut decoder,
        0,
        tool("fc_a", "a", "{\"path\":\"one\"}"),
    ));
    events.extend(done(
        &mut decoder,
        1,
        tool("fc_b", "b", "{\"path\":\"two\"}"),
    ));
    events.extend(finish(&mut decoder));
    let calls = calls(&events);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].call_id.as_str(), "a");
    assert_eq!(calls[0].provider_item_id.as_deref(), Some("fc_a"));
    assert_eq!(calls[0].arguments.as_str(), "{\"path\":\"one\"}");
    assert_eq!(calls[1].call_id.as_str(), "b");
    assert_eq!(calls[1].provider_item_id.as_deref(), Some("fc_b"));
    assert!(events.iter().any(|event| matches!(event, Ok(ProviderEvent::ToolArgumentsDelta { index: 0, fragment }) if fragment == "ne\"}")));
    assert!(events.iter().any(|event| matches!(
        event,
        Ok(ProviderEvent::MessageStop {
            stop_reason: StopReason::ToolUse,
            ..
        })
    )));
    assert!(events.iter().all(Result::is_ok));
    assert_eq!(decoder.end_of_stream().len(), 0);
    assert_eq!(finish(&mut decoder).len(), 0);
}

#[test]
fn responses_calls_are_not_executable_before_the_response_completes() {
    let mut decoder = decoder();
    let events = done(&mut decoder, 0, tool("fc_a", "a", "{}"));
    assert_eq!(calls(&events).len(), 0);
}

#[test]
fn a_completed_response_can_supply_the_full_tool_item() {
    let mut decoder = decoder();
    let events = feed(
        &mut decoder,
        "response.completed",
        &json!({ "response": { "status": "completed", "output": [tool("fc_a", "a", "{}")] } }),
    );
    let calls = calls(&events);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].provider_item_id.as_deref(), Some("fc_a"));
    assert_eq!(calls[0].arguments.as_str(), "{}");
}

#[test]
fn a_completed_response_does_not_repeat_streamed_items() {
    let mut decoder = decoder();
    let raw = json!({ "type": "reasoning", "id": "rs_a", "encrypted_content": "opaque-value", "summary": [] });
    let mut events = done(&mut decoder, 0, raw.clone());
    events.extend(done(&mut decoder, 1, tool("fc_a", "a", "{}")));
    events.extend(feed(
        &mut decoder,
        "response.completed",
        &json!({ "response": { "status": "completed", "output": [raw, tool("fc_a", "a", "{}")] } }),
    ));
    assert!(events.iter().all(Result::is_ok));
    assert_eq!(calls(&events).len(), 1);
    let reasoning = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Ok(ProviderEvent::BlockDone {
                    block: ContentBlock::Reasoning(_),
                    ..
                })
            )
        })
        .count();
    assert_eq!(reasoning, 1);
}

#[test]
fn responses_require_valid_completed_items_before_a_call_is_executable() {
    for item in [
        tool("fc_a", "a", "{bad}"),
        tool("fc_a", "a", "[]"),
        tool("fc_a", "", "{}"),
        tool("", "a", "{}"),
        tool("fc_a", &"a".repeat(257), "{}"),
        tool("fc_a", "a\n", "{}"),
        json!({ "type": "function_call", "id": "fc_a", "call_id": "a", "arguments": "{}" }),
        json!({ "type": "function_call", "id": "fc_a", "call_id": "a", "name": "read_file" }),
    ] {
        let mut decoder = decoder();
        let mut events = done(&mut decoder, 0, item);
        events.extend(finish(&mut decoder));
        assert_eq!(calls(&events).len(), 0);
        assert!(events.iter().any(Result::is_err));
    }
}

#[test]
fn responses_reject_duplicate_call_ids_across_items() {
    let mut decoder = decoder();
    let mut events = done(&mut decoder, 0, tool("fc_a", "same", "{}"));
    events.extend(done(&mut decoder, 1, tool("fc_b", "same", "{}")));
    events.extend(finish(&mut decoder));
    assert_eq!(calls(&events).len(), 0);
    assert!(events.iter().any(Result::is_err));
}

#[test]
fn responses_reject_a_reused_output_index() {
    let mut decoder = decoder();
    added(&mut decoder, 0, tool("fc_a", "a", ""));
    let events = added(&mut decoder, 0, tool("fc_b", "b", ""));
    assert!(events.iter().any(Result::is_err));
}

#[test]
fn responses_reject_a_call_that_changes_identity_before_it_completes() {
    let mut decoder = decoder();
    added(&mut decoder, 0, tool("fc_a", "a", ""));
    let mut events = done(&mut decoder, 0, tool("fc_a", "changed", "{}"));
    events.extend(finish(&mut decoder));
    assert_eq!(calls(&events).len(), 0);
    assert!(events.iter().any(Result::is_err));
}

#[test]
fn responses_reject_a_delta_addressed_to_another_item() {
    let mut decoder = decoder();
    added(&mut decoder, 0, tool("fc_a", "a", ""));
    let events = delta(&mut decoder, 0, "fc_b", "{}");
    assert!(events.iter().any(Result::is_err));
    let mut decoder = ResponsesDecoder::new("model", ProviderKind::OpenAi, Some(ENDPOINT));
    let events = delta(&mut decoder, 3, "fc_a", "{}");
    assert!(events.iter().any(Result::is_err));
}

#[test]
fn responses_do_not_execute_calls_when_the_stream_is_truncated() {
    let mut decoder = decoder();
    let mut events = added(&mut decoder, 0, tool("fc_a", "a", "{"));
    events.extend(decoder.end_of_stream());
    assert_eq!(calls(&events).len(), 0);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Err(ProviderError::TruncatedStream)))
    );
}

#[test]
fn responses_do_not_execute_a_call_without_its_completed_item() {
    let mut decoder = decoder();
    let mut events = added(&mut decoder, 0, tool("fc_a", "a", "{}"));
    events.extend(finish(&mut decoder));
    assert_eq!(calls(&events).len(), 0);
    assert!(events.iter().any(Result::is_err));
}

#[test]
fn an_incomplete_response_does_not_execute_its_calls() {
    let mut decoder = decoder();
    let mut events = done(&mut decoder, 0, tool("fc_a", "a", "{}"));
    events.extend(feed(
        &mut decoder,
        "response.incomplete",
        &json!({ "response": { "incomplete_details": { "reason": "max_output_tokens" } } }),
    ));
    assert_eq!(calls(&events).len(), 0);
    assert!(!events.iter().any(Result::is_err));
    assert!(events.iter().any(|event| matches!(
        event,
        Ok(ProviderEvent::MessageStop {
            stop_reason: StopReason::MaxTokens,
            ..
        })
    )));
}

#[test]
fn an_incomplete_response_with_a_content_filter_stops_as_a_refusal() {
    let mut decoder = decoder();
    let mut events = added(&mut decoder, 0, tool("fc_a", "a", "{"));
    events.extend(feed(
        &mut decoder,
        "response.incomplete",
        &json!({ "response": { "incomplete_details": { "reason": "content_filter" } } }),
    ));
    assert_eq!(calls(&events).len(), 0);
    assert!(events.iter().any(|event| matches!(
        event,
        Ok(ProviderEvent::MessageStop {
            stop_reason: StopReason::Refusal,
            ..
        })
    )));
}

#[test]
fn responses_reasoning_keeps_its_opaque_item_and_provenance() {
    let mut decoder = decoder();
    let raw = json!({ "type": "reasoning", "id": "rs_a", "encrypted_content": "opaque-value", "summary": [{ "type": "summary_text", "text": "Plan." }] });
    let mut events = added(
        &mut decoder,
        0,
        json!({ "type": "reasoning", "id": "rs_a", "summary": [] }),
    );
    events.extend(feed(
        &mut decoder,
        "response.reasoning_summary_text.delta",
        &json!({ "output_index": 0, "delta": "Plan." }),
    ));
    events.extend(done(&mut decoder, 0, raw));
    events.extend(finish(&mut decoder));
    assert!(events.iter().any(|event| matches!(
        event,
        Ok(ProviderEvent::BlockStart {
            index: 0,
            kind: bh_provider::BlockKind::Reasoning
        })
    )));
    let reasoning = events
        .iter()
        .find_map(|event| match event {
            Ok(ProviderEvent::BlockDone {
                block: ContentBlock::Reasoning(reasoning),
                ..
            }) => Some(reasoning),
            _ => None,
        })
        .unwrap();
    assert_eq!(reasoning.provider, ProviderKind::OpenAi);
    assert_eq!(reasoning.origin.as_deref(), Some(SOURCE));
    assert_eq!(reasoning.summary.as_deref(), Some("Plan."));
    let stored: Value = serde_json::from_str(reasoning.raw.get()).unwrap();
    assert_eq!(stored["encrypted_content"], "opaque-value");
    let mut assistant = message(
        Role::Assistant,
        vec![ContentBlock::Reasoning(reasoning.clone())],
    );
    assistant.origin = Some(ModelRef {
        provider: ProviderKind::OpenAi,
        model: "model".to_owned(),
    });
    let body = encoded(&request(vec![assistant]));
    assert_eq!(body["input"][0]["encrypted_content"], "opaque-value");
}

#[test]
fn responses_cached_usage_is_reported_once() {
    let mut decoder = decoder();
    let events = feed(
        &mut decoder,
        "response.completed",
        &json!({ "response": { "status": "completed", "usage": { "input_tokens": 100, "output_tokens": 10, "input_tokens_details": { "cached_tokens": 60 } } } }),
    );
    let usage = events
        .iter()
        .find_map(|event| match event {
            Ok(ProviderEvent::MessageStop { usage, .. }) => Some(*usage),
            _ => None,
        })
        .unwrap();
    assert_eq!(usage.total_input(), 100);
    assert_eq!(usage.input_tokens, 40);
    assert_eq!(usage.cache_read_tokens, 60);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Ok(ProviderEvent::UsageUpdate { .. })))
    );
}

#[test]
fn responses_usage_reports_cache_writes_without_double_counting() {
    let mut decoder = decoder();
    let events = feed(
        &mut decoder,
        "response.completed",
        &json!({ "response": { "status": "completed", "usage": {
            "input_tokens": 100,
            "output_tokens": 10,
            "input_tokens_details": {
                "cached_tokens": 30,
                "cache_write_tokens": 50,
                "cache_write_tokens_details": { "ttl_30m_tokens": 20, "ttl_12h_tokens": 30 }
            }
        } } }),
    );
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
fn responses_errors_are_terminal_and_do_not_return_pending_calls() {
    let mut decoder = decoder();
    done(&mut decoder, 0, tool("fc_a", "a", "{}"));
    let events = feed(
        &mut decoder,
        "response.failed",
        &json!({ "response": { "error": { "message": "provider failure" } } }),
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Err(ProviderError::Stream { .. })))
    );
    assert_eq!(calls(&events).len(), 0);
    assert_eq!(finish(&mut decoder).len(), 0);
    assert_eq!(decoder.end_of_stream().len(), 0);
}

#[test]
fn responses_tool_argument_buffers_are_bounded() {
    let mut decoder = decoder();
    added(&mut decoder, 0, tool("fc_a", "a", ""));
    let events = delta(&mut decoder, 0, "fc_a", &"x".repeat(1024 * 1024 + 1));
    assert!(events.iter().any(Result::is_err));
}

#[test]
fn responses_total_argument_buffers_are_bounded_across_parallel_calls() {
    let mut decoder = decoder();
    let fragment = "x".repeat(1024 * 1024);
    for index in 0..4 {
        added(
            &mut decoder,
            index,
            tool(&format!("fc_{index}"), &format!("call_{index}"), ""),
        );
        let events = delta(&mut decoder, index, &format!("fc_{index}"), &fragment);
        assert!(events.iter().all(Result::is_ok));
    }
    added(&mut decoder, 4, tool("fc_4", "call_4", ""));
    let events = delta(&mut decoder, 4, "fc_4", "x");
    assert!(events.iter().any(Result::is_err));
}

#[test]
fn responses_call_count_is_bounded() {
    let mut decoder = decoder();
    for index in 0..100 {
        let events = added(
            &mut decoder,
            index,
            tool(&format!("fc_{index}"), &format!("call_{index}"), ""),
        );
        assert!(events.iter().all(Result::is_ok));
    }
    let events = added(&mut decoder, 100, tool("fc_100", "call_100", ""));
    assert!(events.iter().any(Result::is_err));
}

#[tokio::test]
async fn responses_cancellation_mid_call_ends_the_stream() {
    let cancel = CancellationToken::new();
    let chunk = b"event: response.output_item.added\ndata: {\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_a\",\"call_id\":\"a\",\"name\":\"read_file\",\"arguments\":\"{\"}}\n\n".to_vec();
    let mut events = provider_events(
        stream::iter([Ok::<_, ProviderError>(chunk)]).chain(stream::pending()),
        decoder(),
        cancel.clone(),
        Deadlines {
            first_event: Instant::now() + Duration::from_secs(5),
            idle: Duration::from_secs(5),
        },
    );
    timeout(Duration::from_secs(1), async {
        loop {
            match events.next().await {
                Some(Ok(ProviderEvent::ToolArgumentsDelta { .. })) => break,
                Some(Ok(_)) => {}
                other => panic!("the tool call did not start: {other:?}"),
            }
        }
    })
    .await
    .unwrap();
    cancel.cancel();
    assert!(matches!(
        events.next().await,
        Some(Err(ProviderError::Cancelled))
    ));
    assert!(events.next().await.is_none());
}

async fn serve(events: &'static str) -> (String, JoinHandle<Value>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut received = Vec::new();
        let mut buffer = [0_u8; 4096];
        let body = loop {
            let read = socket.read(&mut buffer).await.unwrap();
            assert_ne!(read, 0, "the request ended early");
            received.extend_from_slice(&buffer[..read]);
            let Some(end) = received.windows(4).position(|window| window == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&received[..end]).to_ascii_lowercase();
            let length: usize = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            if received.len() >= end + 4 + length {
                break received[end + 4..end + 4 + length].to_vec();
            }
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{events}"
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
        serde_json::from_slice(&body).unwrap()
    });
    (base, server)
}

#[tokio::test]
async fn a_loopback_responses_stream_returns_an_executable_call() {
    let (base, server) = serve(concat!(
        "event: response.created\ndata: {\"response\":{\"id\":\"resp_1\",\"model\":\"model\"}}\n\n",
        "event: response.output_item.added\ndata: {\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_a\",\"call_id\":\"call_a\",\"name\":\"read_file\",\"arguments\":\"\"}}\n\n",
        "event: response.function_call_arguments.delta\ndata: {\"output_index\":0,\"item_id\":\"fc_a\",\"delta\":\"{\\\"path\\\":\\\"one\\\"}\"}\n\n",
        "event: response.function_call_arguments.done\ndata: {\"output_index\":0,\"item_id\":\"fc_a\",\"arguments\":\"{\\\"path\\\":\\\"one\\\"}\"}\n\n",
        "event: response.output_item.done\ndata: {\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_a\",\"call_id\":\"call_a\",\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"one\\\"}\"}}\n\n",
        "event: response.completed\ndata: {\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":10,\"output_tokens\":5}}}\n\n",
    ))
    .await;
    let mut config = OpenAiConfig::api_key("test-key");
    config.base_url = base;
    let provider = OpenAiProvider::new(&config).unwrap();
    let events: Vec<Item> = provider
        .stream(request(Vec::new()), CancellationToken::new())
        .await
        .unwrap()
        .collect()
        .await;
    let body = server.await.unwrap();
    assert_eq!(body["tools"][0]["name"], "read_file");
    assert!(events.iter().all(Result::is_ok));
    let calls = calls(&events);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].call_id.as_str(), "call_a");
    assert_eq!(calls[0].provider_item_id.as_deref(), Some("fc_a"));
    assert_eq!(calls[0].arguments.as_str(), "{\"path\":\"one\"}");
    assert!(matches!(
        events.last(),
        Some(Ok(ProviderEvent::MessageStop {
            stop_reason: StopReason::ToolUse,
            ..
        }))
    ));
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

#[test]
fn responses_unreadable_events_during_a_call_end_the_stream() {
    let mut decoder = decoder();
    added(&mut decoder, 0, tool("fc_a", "a", ""));
    delta(&mut decoder, 0, "fc_a", "{\"path\":\"/");
    let mut events = decoder.decode(&SseEvent {
        event: "response.function_call_arguments.delta".to_owned(),
        data: "{\"output_index\":0,\"delta\":\"tmp/x".to_owned(),
    });
    events.extend(delta(&mut decoder, 0, "fc_a", "\"}"));
    events.extend(done(&mut decoder, 0, tool("fc_a", "a", "{\"path\":\"/\"}")));
    events.extend(finish(&mut decoder));
    assert_eq!(calls(&events).len(), 0);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Err(ProviderError::Protocol { .. })))
    );
}

#[test]
fn responses_an_unreadable_item_event_ends_the_stream_before_any_call() {
    let mut decoder = decoder();
    let mut events = decoder.decode(&SseEvent {
        event: "response.output_item.done".to_owned(),
        data: "{\"output_index\":0,\"item\":{\"type\":\"function_call\"".to_owned(),
    });
    events.extend(finish(&mut decoder));
    assert_eq!(calls(&events).len(), 0);
    assert!(events.iter().any(Result::is_err));
}

#[test]
fn responses_unknown_events_between_fragments_do_not_change_the_final_call() {
    let mut decoder = decoder();
    added(&mut decoder, 0, tool("fc_a", "a", ""));
    let mut events = delta(&mut decoder, 0, "fc_a", "{\"path\":");
    events.extend(feed(
        &mut decoder,
        "response.unknown_delta",
        &json!({ "output_index": 0, "delta": "\"ignored\"" }),
    ));
    events.extend(delta(&mut decoder, 0, "fc_a", "\"one\"}"));
    events.extend(done(
        &mut decoder,
        0,
        tool("fc_a", "a", "{\"path\":\"one\"}"),
    ));
    events.extend(finish(&mut decoder));
    assert_eq!(calls(&events)[0].arguments.as_str(), "{\"path\":\"one\"}");
}

#[test]
fn responses_empty_arguments_become_an_empty_object() {
    let mut decoder = decoder();
    let mut events = done(&mut decoder, 0, tool("fc_a", "a", ""));
    events.extend(finish(&mut decoder));
    assert_eq!(calls(&events)[0].arguments.as_str(), "{}");
}

#[test]
fn responses_malformed_arguments_are_reported_without_losing_parallel_calls() {
    for bad in ["{bad", "[]"] {
        let mut decoder = decoder();
        let mut events = done(&mut decoder, 0, tool("fc_a", "a", "{}"));
        events.extend(done(&mut decoder, 1, tool("fc_b", "b", bad)));
        events.extend(finish(&mut decoder));
        assert_eq!(calls(&events).len(), 1);
        assert_eq!(calls(&events)[0].call_id.as_str(), "a");
        assert_eq!(malformed(&events), ["b"]);
        assert!(events.iter().any(|event| matches!(
            event,
            Ok(ProviderEvent::BlockStart {
                index: 1,
                kind: bh_provider::BlockKind::ToolUse { .. }
            })
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            Ok(ProviderEvent::MessageStop {
                stop_reason: StopReason::ToolUse,
                ..
            })
        )));
    }
}

#[test]
fn responses_error_tool_results_are_marked_in_their_output() {
    let mut failed = result("a", "no such file");
    if let ContentBlock::ToolResult(block) = &mut failed {
        block.is_error = true;
    }
    let body = encoded(&request(vec![message(Role::User, vec![failed])]));
    assert_eq!(body["input"][0]["output"], "Error: no such file");
}

#[test]
fn response_storage_and_retention_are_independent_and_scoped() {
    let user = |text: &str| {
        message(
            Role::User,
            vec![ContentBlock::Text(TextBlock {
                text: text.to_owned(),
            })],
        )
    };
    let mut input = request(vec![user("old"), user("new")]);
    input.cache.enabled = true;
    input.cache.chain = Some(1);
    input.cache.key = Some("scope".to_owned());
    let encode = |req: &bh_provider::ProviderRequest, kind| {
        serde_json::from_slice::<Value>(
            &crate::body::continued(req, kind, None, Some("prior")).unwrap(),
        )
        .unwrap()
    };
    let native = ProviderKind::OpenAi;
    assert_eq!(encode(&input, native)["store"], false);
    input.cache.stored_continuation = true;
    input.model = "gpt-5.4-2026-03-05".to_owned();
    let delta = encode(&input, native);
    assert_eq!(delta["previous_response_id"], "prior");
    assert_eq!(delta["input"].as_array().unwrap().len(), 1);
    assert!(delta["input"].to_string().contains("new"));
    assert!(delta.get("prompt_cache_retention").is_none());
    input.cache.extended_retention = true;
    assert_eq!(encode(&input, native)["prompt_cache_retention"], "24h");
    input.model = "gpt-5.6".to_owned();
    assert_eq!(encode(&input, native)["prompt_cache_options"]["ttl"], "12h");
    let other = encode(&input, ProviderKind::Compatible);
    assert_eq!(other["store"], false);
    assert_eq!(other["input"].as_array().unwrap().len(), 2);
    assert!(other.get("previous_response_id").is_none());
    assert!(other.get("prompt_cache_options").is_none());
    input.cache.enabled = false;
    let disabled = encode(&input, native);
    assert_eq!(disabled["store"], false);
    assert!(disabled.get("prompt_cache_key").is_none());
}

#[test]
fn a_response_carries_the_cost_its_gateway_reports() {
    let mut decoder = decoder();
    let events = feed(
        &mut decoder,
        "response.completed",
        &json!({ "response": { "status": "completed", "usage": { "input_tokens": 100, "output_tokens": 10 }, "providerMetadata": { "gateway": { "cost": "0.0045405" } } } }),
    );
    assert!(events.iter().any(|event| matches!(
        event,
        Ok(ProviderEvent::MessageStop { usage, .. }) if usage.cost_micros == Some(4_541)
    )));
}
