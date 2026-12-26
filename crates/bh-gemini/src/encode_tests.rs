use bh_provider::{CachePlan, ProviderRequest, ReasoningConfig, ReasoningDisplay};
use bh_types::{
    ContentBlock, Effort, ImageBlock, JsonText, Message, Role, SystemPrompt, TextBlock, ToolCallId,
    ToolOrigin, ToolResultBlock, ToolResultPart, ToolSpec, ToolUseBlock,
};
use serde_json::{json, value::RawValue};

use super::{SIGNATURE_SEPARATOR, capabilities_for, contents, encode, encode_cloud};

#[test]
fn advertised_levels_round_trip_through_the_thinking_config() {
    for (model, levels) in [
        ("gemini-3-pro-preview", "low high"),
        ("gemini-3.1-pro-preview", "low medium high"),
        ("gemini-3-flash-preview", "minimal low medium high"),
        ("gemini-4-neon", "low medium high xhigh"),
        ("gemini-4-carbon", "low medium high"),
    ] {
        let mut req = request(model, vec![], vec![]);
        let efforts = capabilities_for(model).efforts;
        assert_eq!(
            efforts
                .iter()
                .map(|e| e.name())
                .collect::<Vec<_>>()
                .join(" "),
            levels
        );
        for effort in efforts {
            req.reasoning.effort = effort;
            assert_eq!(
                encode(&req)["generationConfig"]["thinkingConfig"]["thinkingLevel"],
                effort.name()
            );
        }
    }
}

#[test]
fn thinking_controls_follow_the_model_and_display_mode() {
    let mut req = request("gemini-3-flash-preview", vec![], vec![]);
    req.reasoning.effort = Effort::Medium;
    assert_eq!(
        encode(&req)["generationConfig"]["thinkingConfig"],
        json!({"thinkingLevel":"medium","includeThoughts":true})
    );
    req.model = "gemini-2.5-pro".into();
    req.reasoning.display = ReasoningDisplay::Omitted;
    assert_eq!(
        encode_cloud(&req, "project")["request"]["generationConfig"]["thinkingConfig"],
        json!({"thinkingBudget":4096,"includeThoughts":false})
    );
    req.model = "gemini-2.0-flash".into();
    assert!(
        encode(&req)["generationConfig"]
            .get("thinkingConfig")
            .is_none()
    );
}

fn declaration(schema: &str) -> ToolSpec {
    ToolSpec {
        name: "read_file".to_owned(),
        description: "Read a file.".to_owned(),
        input_schema: RawValue::from_string(schema.to_owned()).unwrap(),
        origin: ToolOrigin::Builtin,
    }
}

fn request(model: &str, messages: Vec<Message>, tools: Vec<ToolSpec>) -> ProviderRequest {
    ProviderRequest {
        model: model.to_owned(),
        system: SystemPrompt::default(),
        messages,
        tools,
        max_output_tokens: 1_000,
        reasoning: ReasoningConfig {
            effort: Effort::None,
            display: ReasoningDisplay::Summarized,
        },
        cache: CachePlan::default(),
    }
}

fn text(role: Role, value: &str) -> Message {
    Message {
        role,
        blocks: vec![ContentBlock::Text(TextBlock {
            text: value.to_owned(),
        })],
        origin: None,
    }
}

fn call(call_id: &str, name: &str, arguments: &str, signature: Option<&str>) -> ContentBlock {
    ContentBlock::ToolUse(ToolUseBlock {
        call_id: ToolCallId::new(call_id.to_owned()),
        name: name.to_owned(),
        arguments: JsonText::new(arguments.to_owned()).unwrap(),
        provider_item_id: signature.map(str::to_owned),
    })
}

fn result(call_id: &str, text: &str, is_error: bool) -> ContentBlock {
    ContentBlock::ToolResult(ToolResultBlock {
        call_id: ToolCallId::new(call_id.to_owned()),
        content: vec![ToolResultPart::Text {
            text: text.to_owned(),
        }],
        is_error,
    })
}

#[test]
fn function_declarations_keep_only_the_schema_keys_gemini_accepts() {
    let schema = r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"path":{"type":"string","description":"A path."}},"required":["path"],"additionalProperties":false}"#;
    let payload = encode(&request(
        "gemini-2.5-pro",
        Vec::new(),
        vec![declaration(schema)],
    ));
    let parameters = &payload["tools"][0]["functionDeclarations"][0]["parameters"];
    assert_eq!(
        parameters,
        &json!({
            "type": "object",
            "properties": {"path": {"type": "string", "description": "A path."}},
            "required": ["path"],
        })
    );
    assert_eq!(
        payload["tools"][0]["functionDeclarations"][0]["name"],
        json!("read_file")
    );
}

#[test]
fn a_request_without_tools_carries_no_tools_field() {
    let payload = encode(&request("gemini-2.5-pro", Vec::new(), Vec::new()));
    assert!(payload.get("tools").is_none());
}

#[test]
fn a_call_and_its_result_come_back_as_gemini_parts() {
    let messages = vec![
        text(Role::User, "Read a.txt"),
        Message {
            role: Role::Assistant,
            blocks: vec![
                ContentBlock::Text(TextBlock {
                    text: "Reading.".to_owned(),
                }),
                call("c1", "read_file", r#"{"path":"a.txt"}"#, None),
            ],
            origin: None,
        },
        Message {
            role: Role::User,
            blocks: vec![result("c1", "one\ntwo", false)],
            origin: None,
        },
    ];
    let contents = contents(&request("gemini-2.5-pro", messages, Vec::new()));
    assert_eq!(
        contents[1],
        json!({
            "role": "model",
            "parts": [
                {"text": "Reading."},
                {"functionCall": {"name": "read_file", "args": {"path": "a.txt"}}},
            ],
        })
    );
    assert_eq!(
        contents[2],
        json!({
            "role": "user",
            "parts": [{"functionResponse": {"name": "read_file", "response": {"result": "one\ntwo"}}}],
        })
    );
}

#[test]
fn a_failed_call_result_is_sent_as_an_error() {
    let contents = contents(&request(
        "gemini-2.5-pro",
        vec![
            Message {
                role: Role::Assistant,
                blocks: vec![call("c1", "run_shell", "{}", None)],
                origin: None,
            },
            Message {
                role: Role::User,
                blocks: vec![result("c1", "the operator denied this tool call", true)],
                origin: None,
            },
        ],
        Vec::new(),
    ));
    assert_eq!(
        contents[1]["parts"][0]["functionResponse"],
        json!({"name": "run_shell", "response": {"error": "the operator denied this tool call"}})
    );
}

#[test]
fn a_result_without_its_call_is_left_out() {
    let contents = contents(&request(
        "gemini-2.5-pro",
        vec![Message {
            role: Role::User,
            blocks: vec![result("missing", "one", false)],
            origin: None,
        }],
        Vec::new(),
    ));
    assert_eq!(contents.len(), 0);
}

#[test]
fn a_thought_signature_is_replayed_only_to_the_model_that_made_it() {
    let stored = format!("gemini-2.5-pro{SIGNATURE_SEPARATOR}opaque-signature");
    let messages = vec![Message {
        role: Role::Assistant,
        blocks: vec![call("c1", "read_file", "{}", Some(&stored))],
        origin: None,
    }];
    let same = contents(&request("gemini-2.5-pro", messages.clone(), Vec::new()));
    assert_eq!(
        same[0]["parts"][0]["thoughtSignature"],
        json!("opaque-signature")
    );
    let other = contents(&request("gemini-2.0-flash", messages, Vec::new()));
    assert!(other[0]["parts"][0].get("thoughtSignature").is_none());
}

#[test]
fn a_signature_that_is_not_a_model_and_a_value_is_ignored() {
    let messages = vec![Message {
        role: Role::Assistant,
        blocks: vec![call("c1", "read_file", "{}", Some("opaque-signature"))],
        origin: None,
    }];
    let contents = contents(&request("gemini-2.5-pro", messages, Vec::new()));
    assert!(contents[0]["parts"][0].get("thoughtSignature").is_none());
}

#[test]
fn the_cloud_envelope_carries_the_model_and_the_project() {
    let payload = encode_cloud(
        &request("gemini-2.5-pro", Vec::new(), Vec::new()),
        "project-1",
    );
    assert_eq!(payload["model"], json!("gemini-2.5-pro"));
    assert_eq!(payload["project"], json!("project-1"));
    assert_eq!(
        payload["request"]["generationConfig"]["maxOutputTokens"],
        json!(1_000)
    );
}

#[test]
fn a_gemini_model_reports_tool_support_and_another_model_does_not() {
    assert!(capabilities_for("gemini-2.5-pro").tools);
    assert!(!capabilities_for("text-bison").tools);
    assert_eq!(
        capabilities_for("gemini-2.5-pro").context_window,
        Some(1_000_000)
    );
    assert_eq!(capabilities_for("text-bison").context_window, None);
}

#[test]
fn the_declaration_description_is_sent() {
    let payload = encode(&request(
        "gemini-2.5-pro",
        Vec::new(),
        vec![declaration(r#"{"type":"object","properties":{}}"#)],
    ));
    let declarations = &payload["tools"][0]["functionDeclarations"][0];
    assert_eq!(declarations["description"], json!("Read a file."));
}

#[test]
fn an_image_in_a_tool_result_is_named_in_the_text() {
    let result = ToolResultBlock {
        call_id: ToolCallId::new("c1"),
        content: vec![ToolResultPart::Image(ImageBlock {
            media_type: "image/png".to_owned(),
            data: "AA==".to_owned(),
        })],
        is_error: false,
    };
    let body = super::response_body(&result);
    let text = body["result"].as_str().unwrap();
    assert!(text.contains("attached"), "{text}");
}
