use std::sync::atomic::{AtomicBool, Ordering};

use bh_provider::ProviderRequest;
use bh_types::{ContentBlock, Message, SystemPrompt, ToolResultPart};

static SECRET_SCANNING: AtomicBool = AtomicBool::new(true);
static ZERO_RETENTION: AtomicBool = AtomicBool::new(false);

pub fn configure(secret_scanning: bool, zero_data_retention: bool) {
    SECRET_SCANNING.store(secret_scanning, Ordering::Release);
    ZERO_RETENTION.store(zero_data_retention, Ordering::Release);
}

pub fn secret_scanning() -> bool {
    SECRET_SCANNING.load(Ordering::Acquire)
}

pub fn zero_data_retention() -> bool {
    ZERO_RETENTION.load(Ordering::Acquire)
}

pub fn scrub(text: &str) -> Option<String> {
    let cleaned = bh_provider::redact_secrets(text);
    (cleaned != text).then_some(cleaned)
}

pub fn scrub_request(request: &mut ProviderRequest) -> usize {
    let mut changed = 0;
    scrub_system(&mut request.system, &mut changed);
    for message in &mut request.messages {
        scrub_message(message, &mut changed);
    }
    changed
}

fn scrub_system(system: &mut SystemPrompt, changed: &mut usize) {
    for segment in &mut system.segments {
        scrub_text(&mut segment.text, changed);
    }
}

fn scrub_message(message: &mut Message, changed: &mut usize) {
    for block in &mut message.blocks {
        match block {
            ContentBlock::Text(block) => scrub_text(&mut block.text, changed),
            ContentBlock::Reasoning(block) => {
                if let Some(summary) = &mut block.summary {
                    scrub_text(summary, changed);
                }
            }
            ContentBlock::ToolUse(block) => {
                let Some(cleaned) = scrub(block.arguments.as_str()) else {
                    continue;
                };
                if let Ok(arguments) = bh_types::JsonText::new(cleaned) {
                    block.arguments = arguments;
                    *changed += 1;
                }
            }
            ContentBlock::ToolResult(block) => {
                for part in &mut block.content {
                    if let ToolResultPart::Text { text } = part {
                        scrub_text(text, changed);
                    }
                }
            }
            ContentBlock::Image(_) => {}
        }
    }
}

fn scrub_text(text: &mut String, changed: &mut usize) {
    if let Some(cleaned) = scrub(text) {
        *text = cleaned;
        *changed += 1;
    }
}

#[cfg(test)]
mod tests {
    use bh_provider::{CachePlan, ReasoningConfig, ReasoningDisplay};
    use bh_types::{Role, TextBlock, ToolResultBlock, ToolUseBlock};
    use serde_json::json;

    use super::*;

    fn request() -> ProviderRequest {
        ProviderRequest {
            model: "test-model".to_owned(),
            system: SystemPrompt::default(),
            messages: Vec::new(),
            tools: Vec::new(),
            max_output_tokens: 100,
            reasoning: ReasoningConfig {
                effort: bh_types::Effort::None,
                display: ReasoningDisplay::Summarized,
            },
            cache: CachePlan::default(),
        }
    }

    #[test]
    fn a_plain_text_has_nothing_to_scrub() {
        assert_eq!(scrub("just a sentence about skills"), None);
        assert_eq!(scrub(""), None);
    }

    fn sample(prefix: &str, body: &str) -> String {
        format!("{prefix}{body}")
    }

    #[test]
    fn common_token_prefixes_are_masked() {
        for text in [
            sample("ghp_", "abcdefghijklmnopqrstuvwxyz1234567890"),
            sample("github_pat_", "11ABCDEFG0123456789_abcdefghij"),
            sample("AKIA", "IOSFODNN7EXAMPLE"),
        ] {
            let masked = bh_provider::redact_secrets(&text);
            assert!(masked.starts_with("[REDACTED]"), "{text} -> {masked}");
        }
        assert_eq!(
            bh_provider::redact_secrets("the ASIAN market"),
            "the ASIAN market"
        );
    }

    #[test]
    fn a_secret_in_user_text_is_masked() {
        let mut input = request();
        input.messages.push(Message {
            role: Role::User,
            blocks: vec![ContentBlock::Text(TextBlock {
                text: format!(
                    "my key is {} and more",
                    sample("sk-", "abcdefghijklmnopqrstuvwxyz123456")
                ),
            })],
            origin: None,
        });
        let changed = scrub_request(&mut input);
        assert_eq!(changed, 1);
        let ContentBlock::Text(block) = &input.messages[0].blocks[0] else {
            panic!("text block expected");
        };
        assert!(
            !block.text.contains("abcdefghijklmnopqrstuvwxyz"),
            "{}",
            block.text
        );
        assert!(block.text.contains("[REDACTED]"), "{}", block.text);
        assert!(block.text.ends_with("and more"), "{}", block.text);
    }

    #[test]
    fn tool_results_and_arguments_are_masked_and_stay_valid_json() {
        let mut input = request();
        input.system.segments.push(bh_types::SystemSegment {
            text: format!(
                "token {}",
                sample("AIza", "SyA12345678901234567890123456789012")
            ),
            stability: bh_types::Stability::Static,
        });
        input.messages.push(Message {
            role: Role::Assistant,
            blocks: vec![ContentBlock::ToolUse(ToolUseBlock {
                call_id: bh_types::ToolCallId::new("call-1".to_owned()),
                name: "run_shell".to_owned(),
                arguments: bh_types::JsonText::new(
                    json!({"command": format!("curl -H 'Authorization: Bearer {}'", sample("sk-", "abcdefghijklmnopqrstuvwxyz123456"))}).to_string(),
                )
                .expect("valid json"),
                provider_item_id: None,
            })],
            origin: None,
        });
        input.messages.push(Message {
            role: Role::User,
            blocks: vec![ContentBlock::ToolResult(ToolResultBlock {
                call_id: bh_types::ToolCallId::new("call-1".to_owned()),
                content: vec![ToolResultPart::Text {
                    text: sample("ghp_", "abcdefghijklmnopqrstuvwxyz1234567890"),
                }],
                is_error: false,
            })],
            origin: None,
        });
        let changed = scrub_request(&mut input);
        assert_eq!(changed, 3, "system segment, tool arguments and tool result");
        assert!(input.system.segments[0].text.contains("[REDACTED]"));
        let ContentBlock::ToolUse(block) = &input.messages[0].blocks[0] else {
            panic!("tool use expected");
        };
        assert!(
            !block.arguments.as_str().contains("wxyz123456"),
            "{}",
            block.arguments.as_str()
        );
        let parsed: serde_json::Value =
            serde_json::from_str(block.arguments.as_str()).expect("arguments stay valid JSON");
        assert!(parsed["command"].as_str().unwrap().contains("[REDACTED]"));
        let ContentBlock::ToolResult(block) = &input.messages[1].blocks[0] else {
            panic!("tool result expected");
        };
        let ToolResultPart::Text { text } = &block.content[0] else {
            panic!("text expected");
        };
        assert_eq!(text.matches("[REDACTED]").count(), 1, "{text}");
    }

    #[test]
    fn a_second_pass_changes_nothing() {
        let mut input = request();
        input.messages.push(Message {
            role: Role::User,
            blocks: vec![ContentBlock::Text(TextBlock {
                text: sample("sk-", "abcdefghijklmnopqrstuvwxyz123456"),
            })],
            origin: None,
        });
        assert_eq!(scrub_request(&mut input), 1);
        assert_eq!(scrub_request(&mut input), 0);
    }

    #[test]
    fn the_switches_follow_configure() {
        let scanning = secret_scanning();
        let retention = zero_data_retention();
        configure(false, true);
        assert!(!secret_scanning());
        assert!(zero_data_retention());
        configure(scanning, retention);
        assert_eq!(secret_scanning(), scanning);
        assert_eq!(zero_data_retention(), retention);
    }
}
