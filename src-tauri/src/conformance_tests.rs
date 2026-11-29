use std::time::Duration;

use bh_provider::{
    ApiKey, CachePlan, Provider, ProviderEvent, ProviderRequest, ReasoningConfig, ReasoningDisplay,
};
use bh_types::{
    ContentBlock, Effort, ProviderKind, Role, StopReason, SystemPrompt, TextBlock, ToolOrigin,
    ToolSpec,
};
use futures_util::StreamExt;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

use bh_types::Message;

const TEXT: &str = "Reading the file.";

fn request() -> ProviderRequest {
    ProviderRequest {
        model: "model".to_owned(),
        system: SystemPrompt::default(),
        messages: vec![Message {
            role: Role::User,
            blocks: vec![ContentBlock::Text(TextBlock {
                text: "Read a.txt and list the folder".to_owned(),
            })],
            origin: None,
        }],
        tools: vec![
            declaration("read_file", "Read a file."),
            declaration("list_dir", "List a folder."),
        ],
        max_output_tokens: 1_000,
        reasoning: ReasoningConfig {
            effort: Effort::None,
            display: ReasoningDisplay::Summarized,
        },
        cache: CachePlan::default(),
    }
}

fn declaration(name: &str, description: &str) -> ToolSpec {
    ToolSpec {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: RawValue::from_string(
            json!({
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"],
            })
            .to_string(),
        )
        .unwrap(),
        origin: ToolOrigin::Builtin,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Summary {
    text: String,
    calls: Vec<(String, String)>,
    stop: Option<StopReason>,
    output_tokens: u64,
}

fn summarise(items: Vec<Result<ProviderEvent, bh_provider::ProviderError>>) -> Summary {
    let mut summary = Summary {
        text: String::new(),
        calls: Vec::new(),
        stop: None,
        output_tokens: 0,
    };
    for item in items {
        match item.expect("the adapter reported an error") {
            ProviderEvent::TextDelta { text, .. } => summary.text.push_str(&text),
            ProviderEvent::BlockDone {
                block: ContentBlock::ToolUse(call),
                ..
            } => summary
                .calls
                .push((call.name, call.arguments.as_str().to_owned())),
            ProviderEvent::MessageStop {
                stop_reason, usage, ..
            } => {
                summary.stop = Some(stop_reason);
                summary.output_tokens = usage.output_tokens;
            }
            _ => {}
        }
    }
    summary
}

fn expected() -> Summary {
    Summary {
        text: TEXT.to_owned(),
        calls: vec![
            ("read_file".to_owned(), r#"{"path":"a.txt"}"#.to_owned()),
            ("list_dir".to_owned(), r#"{"path":"."}"#.to_owned()),
        ],
        stop: Some(StopReason::ToolUse),
        output_tokens: 5,
    }
}

async fn serve(events: &'static str) -> (String, JoinHandle<Value>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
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
            let Some(length) = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
            else {
                break Vec::new();
            };
            let length: usize = length.trim().parse().unwrap();
            if received.len() >= end + 4 + length {
                break received[end + 4..end + 4 + length].to_vec();
            }
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{events}"
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    });
    (root, server)
}

fn declared_names(body: &Value) -> Vec<String> {
    let Some(tools) = body.get("tools").and_then(Value::as_array) else {
        panic!("the request must carry tools");
    };
    let mut names = Vec::new();
    for tool in tools {
        if let Some(declarations) = tool.get("functionDeclarations").and_then(Value::as_array) {
            names.extend(
                declarations
                    .iter()
                    .filter_map(|entry| entry.get("name").and_then(Value::as_str))
                    .map(str::to_owned),
            );
            continue;
        }
        let name = tool.get("name").and_then(Value::as_str).or_else(|| {
            tool.get("function")
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
        });
        if let Some(name) = name {
            names.push(name.to_owned());
        }
    }
    assert!(!names.is_empty(), "the tools must carry names");
    names
}

#[tokio::test]
async fn the_responses_route_reports_the_same_tool_events() {
    let (root, server) = serve(concat!(
        "event: response.created\ndata: {\"response\":{\"id\":\"resp_1\",\"model\":\"model\"}}\n\n",
        "event: response.output_item.added\ndata: {\"output_index\":0,\"item\":{\"type\":\"message\",\"id\":\"msg_1\",\"role\":\"assistant\",\"content\":[]}}\n\n",
        "event: response.output_text.delta\ndata: {\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"Reading the file.\"}\n\n",
        "event: response.output_item.added\ndata: {\"output_index\":1,\"item\":{\"type\":\"function_call\",\"id\":\"fc_a\",\"call_id\":\"call_a\",\"name\":\"read_file\",\"arguments\":\"\"}}\n\n",
        "event: response.function_call_arguments.delta\ndata: {\"output_index\":1,\"item_id\":\"fc_a\",\"delta\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}\n\n",
        "event: response.output_item.done\ndata: {\"output_index\":1,\"item\":{\"type\":\"function_call\",\"id\":\"fc_a\",\"call_id\":\"call_a\",\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}\n\n",
        "event: response.output_item.done\ndata: {\"output_index\":2,\"item\":{\"type\":\"function_call\",\"id\":\"fc_b\",\"call_id\":\"call_b\",\"name\":\"list_dir\",\"arguments\":\"{\\\"path\\\":\\\".\\\"}\"}}\n\n",
        "event: response.completed\ndata: {\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":10,\"output_tokens\":5}}}\n\n",
    ))
    .await;
    let mut config = bh_openai::OpenAiConfig::api_key("test-key");
    config.protocol = bh_openai::OpenAiProtocol::Responses;
    config.base_url = format!("{root}/v1");
    config.kind = ProviderKind::Compatible;
    let provider = bh_openai::OpenAiProvider::new(&config).unwrap();
    let stream = provider
        .stream(request(), CancellationToken::new())
        .await
        .unwrap();
    let items = stream.collect().await;
    let body = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(declared_names(&body), ["read_file", "list_dir"]);
    let summary = summarise(items);
    assert_eq!(summary.text, expected().text);
    assert_eq!(summary.calls, expected().calls);
    assert_eq!(summary.stop, Some(StopReason::ToolUse));
}

#[tokio::test]
async fn the_chat_completions_route_reports_the_same_tool_events() {
    let (root, server) = serve(
        concat!(
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Reading the file.\"}}]}\n\n",
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.txt\\\"}\"}}]}}]}\n\n",
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_b\",\"type\":\"function\",\"function\":{\"name\":\"list_dir\",\"arguments\":\"{\\\"path\\\":\\\".\\\"}\"}}]}}]}\n\n",
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        ),
    )
    .await;
    let mut config = bh_openai::OpenAiConfig::api_key("test-key");
    config.protocol = bh_openai::OpenAiProtocol::Chat;
    config.base_url = format!("{root}/v1");
    config.kind = ProviderKind::OpenAi;
    let provider = bh_openai::OpenAiProvider::new(&config).unwrap();
    let stream = provider
        .stream(request(), CancellationToken::new())
        .await
        .unwrap();
    let items = stream.collect().await;
    let body = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(declared_names(&body), ["read_file", "list_dir"]);
    let summary = summarise(items);
    assert_eq!(summary.text, expected().text);
    assert_eq!(summary.calls, expected().calls);
    assert_eq!(summary.stop, Some(StopReason::ToolUse));
}

#[tokio::test]
async fn the_anthropic_route_reports_the_same_tool_events() {
    let (root, server) = serve(concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"model\",\"content\":[],\"stop_reason\":null,\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Reading the file.\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_a\",\"name\":\"read_file\",\"input\":{}}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_b\",\"name\":\"list_dir\",\"input\":{}}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\".\\\"}\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":5}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    ))
    .await;
    let config = bh_anthropic::AnthropicConfig {
        base_url: root,
        auth: bh_anthropic::AnthropicAuth::Bearer,
        kind: ProviderKind::Compatible,
        ..bh_anthropic::AnthropicConfig::default()
    };
    let key = ApiKey::new("test-key".to_owned()).unwrap();
    let provider = bh_anthropic::AnthropicProvider::new(&key, &config).unwrap();
    let stream = provider
        .stream(request(), CancellationToken::new())
        .await
        .unwrap();
    let items = stream.collect().await;
    let body = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
    let mut names = declared_names(&body);
    names.sort();
    assert_eq!(names, ["list_dir", "read_file"]);
    let summary = summarise(items);
    assert_eq!(summary.text, expected().text);
    assert_eq!(summary.calls, expected().calls);
    assert_eq!(summary.stop, Some(StopReason::ToolUse));
    assert_eq!(summary.output_tokens, expected().output_tokens);
}

#[tokio::test]
async fn the_gemini_route_reports_the_same_tool_events() {
    let (root, server) = serve(concat!(
        "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Reading the file.\"}]}}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"functionCall\":{\"name\":\"read_file\",\"args\":{\"path\":\"a.txt\"}}},{\"functionCall\":{\"name\":\"list_dir\",\"args\":{\"path\":\".\"}}}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":10,\"candidatesTokenCount\":5}}\n\n",
    ))
    .await;
    let config = bh_gemini::GeminiConfig {
        base_url: root,
        auth: bh_gemini::GeminiAuth::ApiKey("test-key".to_owned()),
        retry: bh_provider::RetryPolicy::default(),
        timeouts: bh_gemini::Timeouts::default(),
    };
    let provider = bh_gemini::GeminiProvider::new(&config).unwrap();
    let stream = provider
        .stream(request(), CancellationToken::new())
        .await
        .unwrap();
    let items = stream.collect().await;
    let body = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
    let mut names = declared_names(&body);
    names.sort();
    assert_eq!(names, ["list_dir", "read_file"]);
    let summary = summarise(items);
    assert_eq!(summary.text, expected().text);
    assert_eq!(summary.calls, expected().calls);
    assert_eq!(summary.stop, Some(StopReason::ToolUse));
}
