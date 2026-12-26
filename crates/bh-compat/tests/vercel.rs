use bh_provider::{CachePlan, ProviderEvent, ProviderRequest, ReasoningConfig, ReasoningDisplay};
use bh_types::{
    ContentBlock, Effort, Message, Role, SystemPrompt, TextBlock, ToolOrigin, ToolResultBlock,
    ToolResultPart, ToolSpec,
};
use futures_util::StreamExt;
use serde_json::json;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "Uses AI_GATEWAY_API_KEY and bills two DeepSeek V4.1 Flash requests"]
async fn vercel_streams_a_tool_call_and_uses_its_result() {
    let spec = bh_compat::presets::find("vercel").unwrap();
    let key = std::env::var("AI_GATEWAY_API_KEY").unwrap();
    let models = bh_compat::list_models(&spec, Some(&key)).await.unwrap();
    let model = models
        .iter()
        .find(|m| m.id == "deepseek/deepseek-v4.1-flash")
        .unwrap();
    assert_eq!(model.tools, Some(true));
    let efforts: Vec<_> = model
        .efforts
        .iter()
        .filter_map(|level| Effort::from_name(level))
        .collect();
    assert!(efforts.contains(&Effort::High));
    let provider =
        bh_compat::build_for_model(&spec, Some(&key), None, true, None, model.tools, &efforts)
            .unwrap();
    assert_eq!(provider.capabilities(&model.id).efforts, efforts);
    let mut messages = vec![Message {
        role: Role::User,
        blocks: vec![ContentBlock::Text(TextBlock {
            text: "Call lookup_code once, then reply with only the returned code.".into(),
        })],
        origin: None,
    }];
    for turn in 0..2 {
        let request = ProviderRequest {
            model: model.id.clone(),
            messages: messages.clone(),
            system: SystemPrompt::default(),
            cache: CachePlan::default(),
            reasoning: ReasoningConfig {
                effort: Effort::High,
                display: ReasoningDisplay::Summarized,
            },
            max_output_tokens: 512,
            tools: vec![ToolSpec {
                name: "lookup_code".into(),
                description: "Return the requested code.".into(),
                input_schema: serde_json::value::to_raw_value(
                    &json!({"type":"object","properties":{}}),
                )
                .unwrap(),
                origin: ToolOrigin::Builtin,
            }],
        };
        let mut stream = provider
            .stream(request, CancellationToken::new())
            .await
            .unwrap();
        let mut blocks = Vec::new();
        let mut text = String::new();
        let mut stopped = false;
        while let Some(event) = stream.next().await {
            match event.unwrap() {
                ProviderEvent::BlockDone { block, .. } => blocks.push(block),
                ProviderEvent::TextDelta { text: delta, .. } => text.push_str(&delta),
                ProviderEvent::MessageStop { usage, .. } => {
                    assert!(usage.total_input() > 0 && usage.output_tokens > 0);
                    stopped = true;
                }
                _ => {}
            }
        }
        assert!(stopped);
        if turn == 1 {
            assert_eq!(text.trim(), "BARRY749");
            break;
        }
        let calls: Vec<_> = blocks
            .iter()
            .filter_map(|block| match block {
                ContentBlock::ToolUse(call) => Some(call),
                _ => None,
            })
            .collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "lookup_code");
        let call_id = calls[0].call_id.clone();
        messages.push(Message {
            role: Role::Assistant,
            blocks,
            origin: None,
        });
        messages.push(Message {
            role: Role::User,
            blocks: vec![ContentBlock::ToolResult(ToolResultBlock {
                call_id,
                content: vec![ToolResultPart::Text {
                    text: "BARRY749".into(),
                }],
                is_error: false,
            })],
            origin: None,
        });
    }
}

#[tokio::test]
#[ignore = "Uses AI_GATEWAY_API_KEY and bills two requests with a shared prompt prefix"]
async fn vercel_reports_prompt_reuse_for_deepseek_flash() {
    let spec = bh_compat::presets::find("vercel").unwrap();
    let key = std::env::var("AI_GATEWAY_API_KEY").unwrap();
    let provider = bh_compat::build_for_model(
        &spec,
        Some(&key),
        None,
        true,
        None,
        None,
        &[Effort::None, Effort::High],
    )
    .unwrap();
    let prefix =
        "Each row is a record in the library catalog with a unique identifier. ".repeat(220);
    for suffix in ["A", "B"] {
        let mut request = ProviderRequest {
            model: "deepseek/deepseek-v4.1-flash".into(),
            system: SystemPrompt::default(),
            messages: vec![Message {
                role: Role::User,
                blocks: vec![ContentBlock::Text(TextBlock {
                    text: format!("{prefix}\nReply only with {suffix}"),
                })],
                origin: None,
            }],
            cache: CachePlan::default(),
            reasoning: ReasoningConfig {
                effort: Effort::None,
                display: ReasoningDisplay::Summarized,
            },
            max_output_tokens: 32,
            tools: Vec::new(),
        };
        request.cache.key = Some(bh_provider::cache_key("vercel-live-cache"));
        let mut stream = provider
            .stream(request, CancellationToken::new())
            .await
            .unwrap();
        let mut usage = None;
        let mut answer = String::new();
        while let Some(event) = stream.next().await {
            match event.unwrap() {
                ProviderEvent::MessageStop {
                    usage: final_usage, ..
                } => usage = Some(final_usage),
                ProviderEvent::TextDelta { text, .. } => answer.push_str(&text),
                _ => {}
            }
        }
        let usage = usage.unwrap();
        println!(
            "Prompt {suffix}: {} cached of {} input tokens",
            usage.cache_read_tokens,
            usage.total_input()
        );
        assert_eq!(answer.trim(), suffix);
        assert_eq!(usage.reasoning_tokens, 0);
        assert!(usage.total_input() > 2000);
        if suffix == "B" {
            assert!(usage.cache_read_tokens > 0);
        } else {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    }
}
