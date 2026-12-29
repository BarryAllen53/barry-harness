use bh_provider::{
    CachePlan, Provider, ProviderEvent, ProviderRequest, ReasoningConfig, ReasoningDisplay,
};
use bh_types::{
    ContentBlock, Effort, Message, Role, SystemPrompt, TextBlock, ToolOrigin, ToolResultBlock,
    ToolResultPart, ToolSpec,
};
use futures_util::StreamExt;
use serde_json::json;
use tokio_util::sync::CancellationToken;

struct Reply {
    blocks: Vec<ContentBlock>,
    text: String,
    reasoning_tokens: u64,
}

fn message(role: Role, blocks: Vec<ContentBlock>) -> Message {
    Message {
        role,
        blocks,
        origin: None,
    }
}

async fn ask(
    provider: &dyn Provider,
    model: &str,
    effort: Effort,
    messages: &[Message],
    tools: &[ToolSpec],
) -> Result<Reply, String> {
    let request = ProviderRequest {
        model: model.to_owned(),
        messages: messages.to_vec(),
        system: SystemPrompt::default(),
        cache: CachePlan::default(),
        reasoning: ReasoningConfig {
            effort,
            display: ReasoningDisplay::Summarized,
        },
        max_output_tokens: 2_000,
        tools: tools.to_vec(),
    };
    let mut stream = provider
        .stream(request, CancellationToken::new())
        .await
        .map_err(|error| error.to_string())?;
    let mut reply = Reply {
        blocks: Vec::new(),
        text: String::new(),
        reasoning_tokens: 0,
    };
    while let Some(event) = stream.next().await {
        match event.map_err(|error| error.to_string())? {
            ProviderEvent::BlockDone { block, .. } => reply.blocks.push(block),
            ProviderEvent::TextDelta { text, .. } => reply.text.push_str(&text),
            ProviderEvent::MessageStop { usage, .. } => {
                reply.reasoning_tokens = usage.reasoning_tokens;
                return Ok(reply);
            }
            _ => {}
        }
    }
    Err("the reply ended early".to_owned())
}

fn question(text: &str) -> Message {
    message(
        Role::User,
        vec![ContentBlock::Text(TextBlock { text: text.into() })],
    )
}

fn lookup() -> ToolSpec {
    ToolSpec {
        name: "lookup_code".into(),
        description: "Return the requested code.".into(),
        input_schema: serde_json::value::to_raw_value(&json!({"type":"object","properties":{}}))
            .unwrap(),
        origin: ToolOrigin::Builtin,
    }
}

async fn tool_round(provider: &dyn Provider, model: &str) -> Result<(), String> {
    let mut messages = vec![question(
        "Call lookup_code once, then reply with only the returned code.",
    )];
    let first = ask(provider, model, Effort::Low, &messages, &[lookup()]).await?;
    let call_id = first
        .blocks
        .iter()
        .find_map(|block| match block {
            ContentBlock::ToolUse(call) if call.name == "lookup_code" => Some(call.call_id.clone()),
            _ => None,
        })
        .ok_or("the tool was not called")?;
    messages.push(message(Role::Assistant, first.blocks));
    messages.push(message(
        Role::User,
        vec![ContentBlock::ToolResult(ToolResultBlock {
            call_id,
            content: vec![ToolResultPart::Text {
                text: "BARRY749".into(),
            }],
            is_error: false,
        })],
    ));
    let second = ask(provider, model, Effort::Low, &messages, &[lookup()]).await?;
    if second.text.contains("BARRY749") {
        Ok(())
    } else {
        Err(format!("unexpected answer: {}", second.text))
    }
}

#[tokio::test]
#[ignore = "Uses REFUSELESS_API_KEY and bills up to three short requests per listed model"]
async fn every_refuseless_model_uses_a_tool_and_can_stop_thinking() {
    let spec = bh_compat::presets::find("refuseless").unwrap();
    let key = std::env::var("REFUSELESS_API_KEY").unwrap();
    let models = bh_compat::list_models(&spec, Some(&key)).await.unwrap();
    assert_ne!(models.len(), 0);
    let results = futures_util::stream::iter(models)
        .map(|model| {
            let (spec, key) = (&spec, &key);
            async move {
                let efforts: Vec<_> = model
                    .efforts
                    .iter()
                    .filter_map(|level| Effort::from_name(level))
                    .collect();
                assert!(model.context_window.is_some() && model.max_output.is_some());
                assert!(model.vision.is_some() && efforts.contains(&Effort::Low));
                let provider = bh_compat::build_for_model(
                    spec,
                    Some(key),
                    None,
                    true,
                    None,
                    model.tools,
                    &efforts,
                )
                .unwrap();
                let used_tool = tool_round(provider.as_ref(), &model.id).await;
                println!("{} low: {used_tool:?}", model.id);
                let mut results = vec![used_tool.is_ok()];
                if efforts.contains(&Effort::None) {
                    let messages = [question("What is 17 times 23? Reply with the number.")];
                    let reply =
                        ask(provider.as_ref(), &model.id, Effort::None, &messages, &[]).await;
                    let answer = reply.map(|reply| (reply.text, reply.reasoning_tokens));
                    println!("{} off: {answer:?}", model.id);
                    results
                        .push(answer.is_ok_and(|(text, tokens)| !text.is_empty() && tokens == 0));
                }
                results
            }
        })
        .buffer_unordered(3)
        .concat()
        .await;
    assert!(results.into_iter().all(|passed| passed));
}
