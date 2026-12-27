use bh_provider::{Breakpoint, BreakpointAt, CacheCapabilities, CachePlan, CacheTtl};
use bh_types::{ContentBlock, Message, Role, Stability, SystemPrompt, ToolResultPart, ToolSpec};

const CHARACTERS_PER_TOKEN: u64 = 4;

pub fn plan_cache(
    tools: &[ToolSpec],
    system: &SystemPrompt,
    messages: &[Message],
    capabilities: &CacheCapabilities,
) -> CachePlan {
    plan_cache_with(tools, system, messages, capabilities, true)
}

pub fn plan_cache_with(
    tools: &[ToolSpec],
    system: &SystemPrompt,
    messages: &[Message],
    capabilities: &CacheCapabilities,
    long_ttl: bool,
) -> CachePlan {
    let minimum = u64::from(capabilities.min_prefix_tokens);
    let stable_ttl = if long_ttl && capabilities.ttls.contains(&CacheTtl::OneHour) {
        CacheTtl::OneHour
    } else {
        CacheTtl::FiveMinutes
    };
    let mut characters: u64 = 0;
    let mut breakpoints = Vec::new();

    characters += tools.iter().map(tool_characters).sum::<u64>();
    if !tools.is_empty() && tokens(characters) >= minimum {
        breakpoints.push(Breakpoint {
            at: BreakpointAt::LastTool,
            ttl: stable_ttl,
        });
    }

    let last_stable = system
        .segments
        .iter()
        .rposition(|segment| segment.stability <= Stability::Project);
    let first_system = last_stable.is_some_and(|last| last > 0)
        && tokens(characters + count(&system.segments[0].text)) >= minimum;
    let system_start = breakpoints.len();
    let mut system_characters = system.segments.iter().map(|segment| count(&segment.text));
    if let Some(last_stable) = last_stable {
        characters += system_characters
            .by_ref()
            .take(last_stable + 1)
            .sum::<u64>();
        if tokens(characters) >= minimum {
            breakpoints.push(Breakpoint {
                at: BreakpointAt::SystemSegment(last_stable),
                ttl: stable_ttl,
            });
        }
    }
    characters += system_characters.sum::<u64>();

    let anchor_message = previous_request_tail(messages);
    let tail_message = messages.len().checked_sub(1);
    let mut since_anchor = 0_u32;
    let mut anchor = None;
    let mut tail = None;
    for (message_index, message) in messages.iter().enumerate() {
        for (block_index, block) in message.blocks.iter().enumerate() {
            characters += block_characters(block);
            since_anchor = since_anchor.saturating_add(1);
            if matches!(block, ContentBlock::Reasoning(_)) || tokens(characters) < minimum {
                continue;
            }
            let position = BreakpointAt::MessageBlock {
                message: message_index,
                block: block_index,
            };
            if Some(message_index) == anchor_message {
                anchor = Some(position);
                since_anchor = 0;
            }
            if Some(message_index) == tail_message {
                tail = Some(position);
            }
        }
    }
    let budget = usize::from(capabilities.max_breakpoints.min(4));
    let prefix_slots = budget.saturating_sub(usize::from(tail.is_some()));
    breakpoints.truncate(prefix_slots);
    let free = prefix_slots - breakpoints.len();
    let distant = anchor.is_some() && since_anchor >= capabilities.lookback_blocks;
    if first_system && free > usize::from(distant) {
        breakpoints.insert(
            system_start,
            Breakpoint {
                at: BreakpointAt::SystemSegment(0),
                ttl: stable_ttl,
            },
        );
    }
    let anchor = anchor.filter(|_| breakpoints.len() < prefix_slots);
    for at in [anchor, tail].into_iter().flatten() {
        breakpoints.push(Breakpoint {
            at,
            ttl: CacheTtl::FiveMinutes,
        });
    }
    breakpoints.truncate(budget);
    CachePlan {
        breakpoints,
        key: None,
        enabled: true,
        long_ttl,
        ..CachePlan::default()
    }
}

fn previous_request_tail(messages: &[Message]) -> Option<usize> {
    let last = messages.len().checked_sub(1)?;
    (0..last).rev().find(|&index| {
        messages[index].role == Role::User && messages[index + 1].role == Role::Assistant
    })
}

fn tokens(characters: u64) -> u64 {
    characters / CHARACTERS_PER_TOKEN
}

fn count(text: &str) -> u64 {
    u64::try_from(text.chars().count()).unwrap_or(u64::MAX)
}

fn tool_characters(tool: &ToolSpec) -> u64 {
    count(&tool.name) + count(&tool.description) + count(tool.input_schema.get())
}

fn block_characters(block: &ContentBlock) -> u64 {
    match block {
        ContentBlock::Text(text) => count(&text.text),
        ContentBlock::Reasoning(reasoning) => count(reasoning.raw.get()),
        ContentBlock::ToolUse(tool_use) => {
            count(&tool_use.name) + count(tool_use.arguments.as_str())
        }
        ContentBlock::ToolResult(result) => result
            .content
            .iter()
            .map(|part| match part {
                ToolResultPart::Text { text } => count(text),
                ToolResultPart::Image(_) => 6_400,
                ToolResultPart::Media(_) => 20_000,
            })
            .sum(),
        ContentBlock::Image(_) => 6_400,
    }
}

#[test]
fn stable_system_prefixes_yield_to_distant_history_and_the_tail() {
    let mut caps = CacheCapabilities {
        mode: bh_provider::CacheMode::ExplicitBreakpoints,
        max_breakpoints: 3,
        min_prefix_tokens: 1,
        ttls: vec![CacheTtl::FiveMinutes],
        lookback_blocks: 20,
    };
    let system = SystemPrompt {
        segments: [Stability::Static, Stability::Project]
            .into_iter()
            .map(|stability| bh_types::SystemSegment {
                text: "instructions".into(),
                stability,
            })
            .collect(),
    };
    let messages = [Role::User, Role::Assistant, Role::User].map(|role| Message {
        role,
        origin: None,
        blocks: vec![ContentBlock::Text(bh_types::TextBlock {
            text: "hello".into(),
        })],
    });
    let positions = |caps: &CacheCapabilities| {
        plan_cache(&[], &system, &messages, caps)
            .breakpoints
            .into_iter()
            .map(|bp| bp.at)
            .collect::<Vec<_>>()
    };
    let tail = BreakpointAt::MessageBlock {
        message: 2,
        block: 0,
    };
    assert_eq!(
        positions(&caps),
        [
            BreakpointAt::SystemSegment(0),
            BreakpointAt::SystemSegment(1),
            tail
        ]
    );
    caps.lookback_blocks = 2;
    assert_eq!(
        positions(&caps),
        [
            BreakpointAt::SystemSegment(1),
            BreakpointAt::MessageBlock {
                message: 0,
                block: 0
            },
            tail
        ]
    );
    caps.max_breakpoints = 1;
    assert_eq!(positions(&caps), [tail]);
    caps.max_breakpoints = 0;
    assert_eq!(positions(&caps), Vec::<BreakpointAt>::new());
}
