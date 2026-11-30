use bh_provider::{CacheCapabilities, CacheMode, CacheTtl, ProviderCapabilities, ReasoningDisplay};
use bh_types::Effort;

const CURRENT_FAMILY_PREFIXES: [&str; 4] = [
    "claude-opus-5",
    "claude-sonnet-5-5",
    "claude-haiku-5-5",
    "claude-fable-5",
];

pub fn capabilities_for(model: &str) -> ProviderCapabilities {
    official_capabilities(model, None)
}

pub(crate) fn official_capabilities(
    model: &str,
    configured: Option<&ProviderCapabilities>,
) -> ProviderCapabilities {
    if CURRENT_FAMILY_PREFIXES
        .iter()
        .any(|prefix| model.starts_with(prefix))
    {
        current_family()
    } else {
        configured.cloned().unwrap_or_else(unknown_model)
    }
}

pub(crate) fn compatible_capabilities(
    configured: Option<&ProviderCapabilities>,
) -> ProviderCapabilities {
    let mut capabilities = configured.cloned().unwrap_or_else(compatible_default);
    capabilities.cache = without_cache();
    capabilities.tools = true;
    capabilities
}

fn current_family() -> ProviderCapabilities {
    ProviderCapabilities {
        context_window: 1_000_000,
        max_output_tokens: 128_000,
        efforts: vec![
            Effort::Low,
            Effort::Medium,
            Effort::High,
            Effort::Xhigh,
            Effort::Max,
        ],
        reasoning_display: vec![ReasoningDisplay::Summarized, ReasoningDisplay::Omitted],
        tools: true,
        parallel_tool_calls: true,
        vision_input: true,
        cache: CacheCapabilities {
            mode: CacheMode::ExplicitBreakpoints,
            max_breakpoints: 4,
            min_prefix_tokens: 512,
            ttls: vec![CacheTtl::FiveMinutes, CacheTtl::OneHour],
            lookback_blocks: 20,
        },
        streaming_tool_args: true,
    }
}

fn unknown_model() -> ProviderCapabilities {
    ProviderCapabilities {
        context_window: 200_000,
        max_output_tokens: 32_000,
        efforts: vec![Effort::Low, Effort::Medium, Effort::High],
        reasoning_display: vec![ReasoningDisplay::Summarized, ReasoningDisplay::Omitted],
        tools: true,
        parallel_tool_calls: true,
        vision_input: true,
        cache: CacheCapabilities {
            mode: CacheMode::ExplicitBreakpoints,
            max_breakpoints: 4,
            min_prefix_tokens: 4096,
            ttls: vec![CacheTtl::FiveMinutes],
            lookback_blocks: 20,
        },
        streaming_tool_args: true,
    }
}

fn compatible_default() -> ProviderCapabilities {
    ProviderCapabilities {
        context_window: 200_000,
        max_output_tokens: 32_000,
        efforts: Vec::new(),
        reasoning_display: Vec::new(),
        tools: true,
        parallel_tool_calls: true,
        vision_input: false,
        cache: without_cache(),
        streaming_tool_args: true,
    }
}

fn without_cache() -> CacheCapabilities {
    CacheCapabilities {
        mode: CacheMode::ExplicitBreakpoints,
        max_breakpoints: 0,
        min_prefix_tokens: 0,
        ttls: Vec::new(),
        lookback_blocks: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::compatible_capabilities;

    #[test]
    fn a_compatible_anthropic_endpoint_reports_tools() {
        assert!(compatible_capabilities(None).tools);
    }
}
