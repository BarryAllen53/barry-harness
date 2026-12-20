use bh_provider::{
    BreakpointAt, CachePlan, CacheTtl, ProviderCapabilities, ProviderError, ProviderRequest,
    ReasoningDisplay,
};
use bh_types::{
    ContentBlock, Effort, Message, Role, ToolResultBlock, ToolResultPart, ToolUseBlock,
};
use serde::Serialize;
use serde_json::value::RawValue;

use crate::{Dialect, assembler::ReasoningOrigin};

#[derive(Serialize)]
struct MessagesBody<'a> {
    model: &'a str,
    max_tokens: u32,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<Thinking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<OutputConfig>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    system: Vec<WireText<'a>>,
    messages: Vec<WireMessage<'a>>,
}

#[derive(Serialize)]
struct Thinking {
    #[serde(rename = "type")]
    kind: &'static str,
    display: &'static str,
}

#[derive(Serialize)]
struct OutputConfig {
    effort: &'static str,
}

#[derive(Clone, Copy, Serialize)]
struct CacheControl {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttl: Option<&'static str>,
}

impl CacheControl {
    fn new(ttl: CacheTtl) -> Self {
        Self {
            kind: "ephemeral",
            ttl: match ttl {
                CacheTtl::FiveMinutes => None,
                CacheTtl::OneHour => Some("1h"),
            },
        }
    }
}

#[derive(Serialize)]
struct WireTool<'a> {
    name: &'a str,
    description: &'a str,
    input_schema: &'a RawValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<CacheControl>,
}

#[derive(Serialize)]
struct WireText<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<CacheControl>,
}

#[derive(Serialize)]
struct WireMessage<'a> {
    role: &'static str,
    content: Vec<WireBlock<'a>>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum WireBlock<'a> {
    Text(WireText<'a>),
    Reasoning(&'a RawValue),
    ToolUse(WireToolUse<'a>),
    ToolResult(WireToolResult<'a>),
    Image(WireImage<'a>),
}

#[derive(Serialize)]
struct WireImage<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    source: WireImageSource<'a>,
}

#[derive(Serialize)]
struct WireImageSource<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    media_type: &'a str,
    data: &'a str,
}

#[derive(Serialize)]
struct WireToolUse<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    id: &'a str,
    name: &'a str,
    input: &'a RawValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<CacheControl>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum WireToolResultPart<'a> {
    Text(WireText<'a>),
    Image(WireImage<'a>),
}

#[derive(Serialize)]
struct WireToolResult<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    tool_use_id: &'a str,
    content: Vec<WireToolResultPart<'a>>,
    #[serde(skip_serializing_if = "is_false")]
    is_error: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<CacheControl>,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Default)]
struct Markers {
    last_tool: Option<CacheControl>,
    system: Vec<(usize, CacheControl)>,
    blocks: Vec<(usize, usize, CacheControl)>,
}

impl Markers {
    fn system(&self, segment: usize) -> Option<CacheControl> {
        self.system
            .iter()
            .find(|(index, _)| *index == segment)
            .map(|(_, control)| *control)
    }

    fn block(&self, message: usize, block: usize) -> Option<CacheControl> {
        self.blocks
            .iter()
            .find(|(m, b, _)| *m == message && *b == block)
            .map(|(_, _, control)| *control)
    }
}

pub(crate) fn encode(
    request: &ProviderRequest,
    capabilities: &ProviderCapabilities,
    reasoning_origin: &ReasoningOrigin,
    dialect: Dialect,
    stream: bool,
) -> Result<Vec<u8>, ProviderError> {
    let reasoning = reasoning_config(request, capabilities, dialect)?;
    let markers = if capabilities.cache.max_breakpoints > 0 {
        markers(&request.cache, request, capabilities)?
    } else {
        Markers::default()
    };
    let tool_count = request.tools.len();
    let tools = request
        .tools
        .iter()
        .enumerate()
        .map(|(index, tool)| WireTool {
            name: &tool.name,
            description: &tool.description,
            input_schema: &tool.input_schema,
            cache_control: if index + 1 == tool_count {
                markers.last_tool
            } else {
                None
            },
        })
        .collect();
    let system = request
        .system
        .segments
        .iter()
        .enumerate()
        .map(|(index, segment)| WireText {
            kind: "text",
            text: &segment.text,
            cache_control: markers.system(index),
        })
        .collect();
    let messages = wire_messages(&request.messages, &markers, reasoning_origin)?;
    let (thinking, output_config) = reasoning.unzip();
    let body = MessagesBody {
        model: &request.model,
        max_tokens: if stream { request.max_output_tokens } else { 0 },
        stream,
        thinking,
        output_config,
        tools,
        system,
        messages,
    };
    serde_json::to_vec(&body).map_err(|error| ProviderError::InvalidRequest {
        reason: format!("request body could not be serialized: {error}"),
    })
}

fn reasoning_config(
    request: &ProviderRequest,
    capabilities: &ProviderCapabilities,
    dialect: Dialect,
) -> Result<Option<(Thinking, OutputConfig)>, ProviderError> {
    if request.reasoning.effort == Effort::None
        || (dialect == Dialect::Compatible && capabilities.efforts.is_empty())
    {
        return Ok(None);
    }
    let effort = effort_value(request.reasoning.effort, capabilities)?;
    let display = display_value(request.reasoning.display, capabilities)?;
    Ok(Some((
        Thinking {
            kind: "adaptive",
            display,
        },
        OutputConfig { effort },
    )))
}

fn effort_value(
    effort: Effort,
    capabilities: &ProviderCapabilities,
) -> Result<&'static str, ProviderError> {
    let value = match effort {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::Xhigh => "xhigh",
        Effort::Max => "max",
        Effort::None | Effort::Minimal => {
            return Err(ProviderError::InvalidRequest {
                reason: format!("effort {effort:?} is not supported by Anthropic models"),
            });
        }
    };
    if capabilities.efforts.contains(&effort) {
        Ok(value)
    } else {
        Err(ProviderError::InvalidRequest {
            reason: format!("effort {value} is not supported by this model"),
        })
    }
}

fn display_value(
    display: ReasoningDisplay,
    capabilities: &ProviderCapabilities,
) -> Result<&'static str, ProviderError> {
    if !capabilities.reasoning_display.contains(&display) {
        return Err(ProviderError::InvalidRequest {
            reason: format!("reasoning display {display:?} is not supported by this model"),
        });
    }
    Ok(match display {
        ReasoningDisplay::Summarized => "summarized",
        ReasoningDisplay::Omitted => "omitted",
    })
}

fn invalid_plan(reason: impl Into<String>) -> ProviderError {
    ProviderError::InvalidRequest {
        reason: format!("invalid cache plan: {}", reason.into()),
    }
}

fn markers(
    plan: &CachePlan,
    request: &ProviderRequest,
    capabilities: &ProviderCapabilities,
) -> Result<Markers, ProviderError> {
    if plan.breakpoints.len() > usize::from(capabilities.cache.max_breakpoints) {
        return Err(invalid_plan(format!(
            "{} breakpoints exceed the limit of {}",
            plan.breakpoints.len(),
            capabilities.cache.max_breakpoints
        )));
    }
    let mut markers = Markers {
        last_tool: None,
        system: Vec::new(),
        blocks: Vec::new(),
    };
    for (position, breakpoint) in plan.breakpoints.iter().enumerate() {
        if let Some(previous) = position.checked_sub(1).map(|index| plan.breakpoints[index]) {
            if previous.at >= breakpoint.at {
                return Err(invalid_plan(
                    "breakpoints must be unique and in prompt order",
                ));
            }
            if previous.ttl < breakpoint.ttl {
                return Err(invalid_plan("longer TTL entries must precede shorter ones"));
            }
        }
        if !capabilities.cache.ttls.contains(&breakpoint.ttl) {
            return Err(invalid_plan(format!(
                "TTL {:?} is not supported by this model",
                breakpoint.ttl
            )));
        }
        let control = CacheControl::new(breakpoint.ttl);
        match breakpoint.at {
            BreakpointAt::LastTool => {
                if request.tools.is_empty() {
                    return Err(invalid_plan("tool breakpoint without tools"));
                }
                markers.last_tool = Some(control);
            }
            BreakpointAt::SystemSegment(segment) => {
                if segment >= request.system.segments.len() {
                    return Err(invalid_plan(format!(
                        "system segment {segment} does not exist"
                    )));
                }
                markers.system.push((segment, control));
            }
            BreakpointAt::MessageBlock { message, block } => {
                let target = request
                    .messages
                    .get(message)
                    .and_then(|candidate| candidate.blocks.get(block))
                    .ok_or_else(|| {
                        invalid_plan(format!("message {message} block {block} does not exist"))
                    })?;
                if matches!(target, ContentBlock::Reasoning(_)) {
                    return Err(invalid_plan(format!(
                        "message {message} block {block} is a reasoning block"
                    )));
                }
                markers.blocks.push((message, block, control));
            }
        }
    }
    Ok(markers)
}

fn wire_messages<'a>(
    messages: &'a [Message],
    markers: &Markers,
    reasoning_origin: &ReasoningOrigin,
) -> Result<Vec<WireMessage<'a>>, ProviderError> {
    let mut wire_messages: Vec<WireMessage<'a>> = Vec::with_capacity(messages.len());
    for (index, message) in messages.iter().enumerate() {
        let wire = wire_message(index, message, markers, reasoning_origin)?;
        if wire.content.is_empty() {
            continue;
        }
        match wire_messages.last_mut() {
            Some(previous) if previous.role == wire.role => previous.content.extend(wire.content),
            _ => wire_messages.push(wire),
        }
    }
    Ok(wire_messages)
}

fn wire_message<'a>(
    message_index: usize,
    message: &'a Message,
    markers: &Markers,
    reasoning_origin: &ReasoningOrigin,
) -> Result<WireMessage<'a>, ProviderError> {
    let mut content = Vec::with_capacity(message.blocks.len());
    for (block_index, block) in message.blocks.iter().enumerate() {
        let cache_control = markers.block(message_index, block_index);
        let wire = match block {
            ContentBlock::Text(text) => WireBlock::Text(WireText {
                kind: "text",
                text: &text.text,
                cache_control,
            }),
            ContentBlock::Reasoning(reasoning) => {
                if !reasoning_origin.owns(reasoning) {
                    continue;
                }
                WireBlock::Reasoning(&reasoning.raw)
            }
            ContentBlock::ToolUse(tool_use) => {
                WireBlock::ToolUse(wire_tool_use(tool_use, cache_control)?)
            }
            ContentBlock::ToolResult(result) => {
                WireBlock::ToolResult(wire_tool_result(result, cache_control))
            }
            ContentBlock::Image(image) => WireBlock::Image(WireImage {
                kind: "image",
                source: WireImageSource {
                    kind: "base64",
                    media_type: &image.media_type,
                    data: &image.data,
                },
            }),
        };
        content.push(wire);
    }
    Ok(WireMessage {
        role: match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        },
        content,
    })
}

fn wire_tool_use(
    tool_use: &ToolUseBlock,
    cache_control: Option<CacheControl>,
) -> Result<WireToolUse<'_>, ProviderError> {
    let input =
        serde_json::from_str::<&RawValue>(tool_use.arguments.as_str()).map_err(|error| {
            ProviderError::InvalidRequest {
                reason: format!(
                    "tool call {} arguments are not JSON: {error}",
                    tool_use.call_id
                ),
            }
        })?;
    Ok(WireToolUse {
        kind: "tool_use",
        id: tool_use.call_id.as_str(),
        name: &tool_use.name,
        input,
        cache_control,
    })
}

fn wire_tool_result(
    result: &ToolResultBlock,
    cache_control: Option<CacheControl>,
) -> WireToolResult<'_> {
    WireToolResult {
        kind: "tool_result",
        tool_use_id: result.call_id.as_str(),
        content: result
            .content
            .iter()
            .map(|part| match part {
                ToolResultPart::Text { text } => WireToolResultPart::Text(WireText {
                    kind: "text",
                    text: if text.is_empty() { "(no output)" } else { text },
                    cache_control: None,
                }),
                ToolResultPart::Image(image) => WireToolResultPart::Image(WireImage {
                    kind: "image",
                    source: WireImageSource {
                        kind: "base64",
                        media_type: &image.media_type,
                        data: &image.data,
                    },
                }),
                ToolResultPart::Media(_) => WireToolResultPart::Text(WireText {
                    kind: "text",
                    text: "[a media file was returned but this model cannot view it in a tool result]",
                    cache_control: None,
                }),
            })
            .collect(),
        is_error: result.is_error,
        cache_control,
    }
}

#[cfg(test)]
mod tests {
    use bh_types::{ImageBlock, ToolCallId, ToolResultBlock, ToolResultPart};

    use super::{markers, reasoning_config, wire_tool_result};
    use crate::{
        Dialect, capabilities::compatible_capabilities, capabilities::official_capabilities,
    };
    use bh_provider::{
        Breakpoint, BreakpointAt, CachePlan, CacheTtl, ProviderRequest, ReasoningConfig,
        ReasoningDisplay,
    };
    use bh_types::{Effort, Stability, SystemPrompt, SystemSegment};

    fn request(effort: Effort) -> ProviderRequest {
        ProviderRequest {
            model: "claude-opus-5".to_owned(),
            system: SystemPrompt::default(),
            messages: Vec::new(),
            tools: Vec::new(),
            max_output_tokens: 1024,
            reasoning: ReasoningConfig {
                effort,
                display: ReasoningDisplay::Summarized,
            },
            cache: CachePlan::default(),
        }
    }

    #[test]
    fn no_effort_leaves_thinking_out_for_both_dialects() {
        let capabilities = official_capabilities("claude-opus-5", None);
        assert!(capabilities.efforts.contains(&Effort::Low));
        for dialect in [Dialect::Official, Dialect::Compatible] {
            assert!(
                reasoning_config(&request(Effort::None), &capabilities, dialect)
                    .unwrap()
                    .is_none()
            );
        }
        assert!(
            reasoning_config(&request(Effort::Minimal), &capabilities, Dialect::Official).is_err()
        );
    }

    #[test]
    fn compatible_cache_hints_add_markers_only_when_enabled() {
        let mut request = request(Effort::None);
        request.system.segments.push(SystemSegment {
            text: "stable system text".repeat(400),
            stability: Stability::Static,
        });
        request.cache = CachePlan {
            breakpoints: vec![Breakpoint {
                at: BreakpointAt::SystemSegment(0),
                ttl: CacheTtl::FiveMinutes,
            }],
            ..CachePlan::default()
        };
        let enabled = compatible_capabilities(None, true);
        let enabled_markers = markers(&request.cache, &request, &enabled).unwrap();
        assert!(enabled_markers.system(0).is_some());
        let disabled = compatible_capabilities(None, false);
        assert!(markers(&request.cache, &request, &disabled).is_err());
    }

    #[test]
    fn refresh_keeps_the_same_prefix_without_requesting_output() {
        let mut input = request(Effort::None);
        input.system.segments.push(SystemSegment {
            text: "stable system text".repeat(1500),
            stability: Stability::Static,
        });
        input.cache.enabled = true;
        input.cache.breakpoints.push(Breakpoint {
            at: BreakpointAt::SystemSegment(0),
            ttl: CacheTtl::FiveMinutes,
        });
        let origin = super::ReasoningOrigin {
            kind: bh_types::ProviderKind::Anthropic,
            origin: None,
        };
        let caps = official_capabilities(&input.model, None);
        let payload = |stream| {
            serde_json::from_slice::<serde_json::Value>(
                &super::encode(&input, &caps, &origin, Dialect::Official, stream).unwrap(),
            )
            .unwrap()
        };
        let mut expected = payload(true);
        assert_eq!(expected["system"][0]["cache_control"]["type"], "ephemeral");
        expected["max_tokens"] = 0.into();
        expected["stream"] = false.into();
        assert_eq!(expected, payload(false));
    }

    #[test]
    fn a_tool_result_keeps_its_image() {
        let result = ToolResultBlock {
            call_id: ToolCallId::new("c1"),
            content: vec![
                ToolResultPart::Text {
                    text: "screen".to_owned(),
                },
                ToolResultPart::Image(ImageBlock {
                    media_type: "image/png".to_owned(),
                    data: "iVBORw0KGgo=".to_owned(),
                }),
            ],
            is_error: false,
        };
        let wire = serde_json::to_value(wire_tool_result(&result, None)).unwrap();
        assert_eq!(wire["tool_use_id"], "c1");
        assert_eq!(wire["content"][0]["type"], "text");
        assert_eq!(wire["content"][0]["text"], "screen");
        assert_eq!(wire["content"][1]["type"], "image");
        assert_eq!(wire["content"][1]["source"]["type"], "base64");
        assert_eq!(wire["content"][1]["source"]["media_type"], "image/png");
        assert_eq!(wire["content"][1]["source"]["data"], "iVBORw0KGgo=");
    }

    #[test]
    fn an_empty_tool_result_is_never_sent_as_an_empty_text_block() {
        let result = ToolResultBlock {
            call_id: ToolCallId::new("c2"),
            content: vec![ToolResultPart::Text {
                text: String::new(),
            }],
            is_error: false,
        };
        let wire = serde_json::to_value(wire_tool_result(&result, None)).unwrap();
        assert_eq!(wire["content"][0]["text"], "(no output)");
    }
}
