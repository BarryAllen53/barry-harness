use bh_provider::{CacheCapabilities, CacheMode, CacheTtl, ProviderCapabilities, ReasoningDisplay};
use bh_types::Effort;

const CURRENT_FAMILY_PREFIXES: [&str; 5] = [
    "claude-opus-5",
    "claude-sonnet-5-5",
    "claude-haiku-5-5",
    "claude-fable-5",
    "claude-mythos-5",
];

const MILLION_CONTEXT_PREFIXES: [&str; 6] = [
    "claude-sonnet-5",
    "claude-sonnet-4-6",
    "claude-opus-4-6",
    "claude-opus-4-7",
    "claude-opus-4-8",
    "claude-mythos",
];

const STANDARD_CONTEXT_PREFIXES: [&str; 1] = ["claude-haiku-4-5"];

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
        configured.cloned().unwrap_or_else(|| {
            let mut capabilities =
                unknown_model(known_context_window(model), minimum_prefix(model));
            if model.starts_with("claude-opus-4-7")
                || model.starts_with("claude-opus-4-8")
                || model.starts_with("claude-sonnet-5")
            {
                capabilities.efforts.extend([Effort::Xhigh, Effort::Max]);
            } else if model.starts_with("claude-opus-4-6")
                || model.starts_with("claude-sonnet-4-6")
                || model.starts_with("claude-mythos-preview")
            {
                capabilities.efforts.push(Effort::Max);
            }
            capabilities
        })
    }
}

fn minimum_prefix(model: &str) -> u32 {
    let starts = |prefixes: &[&str]| prefixes.iter().any(|prefix| model.starts_with(prefix));
    if starts(&["claude-opus-4-8", "claude-sonnet-5", "claude-sonnet-4-6"]) {
        1_024
    } else if starts(&["claude-mythos-preview", "claude-opus-4-7"]) {
        2_048
    } else {
        4_096
    }
}

fn known_context_window(model: &str) -> Option<u64> {
    let starts = |prefixes: &[&str]| prefixes.iter().any(|prefix| model.starts_with(prefix));
    if starts(&MILLION_CONTEXT_PREFIXES) {
        Some(1_000_000)
    } else if starts(&STANDARD_CONTEXT_PREFIXES) {
        Some(200_000)
    } else {
        None
    }
}

pub(crate) fn compatible_capabilities(
    configured: Option<&ProviderCapabilities>,
    cache_hints: bool,
) -> ProviderCapabilities {
    let mut capabilities = configured.cloned().unwrap_or_else(compatible_default);
    capabilities.cache = if cache_hints {
        CacheCapabilities {
            mode: CacheMode::ExplicitBreakpoints,
            max_breakpoints: 4,
            min_prefix_tokens: 1_024,
            ttls: vec![CacheTtl::FiveMinutes],
            lookback_blocks: 20,
        }
    } else {
        without_cache()
    };
    capabilities.tools = true;
    capabilities
}

fn current_family() -> ProviderCapabilities {
    ProviderCapabilities {
        context_window: Some(1_000_000),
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

fn unknown_model(context_window: Option<u64>, minimum_prefix_tokens: u32) -> ProviderCapabilities {
    ProviderCapabilities {
        context_window,
        max_output_tokens: 32_000,
        efforts: vec![Effort::Low, Effort::Medium, Effort::High],
        reasoning_display: vec![ReasoningDisplay::Summarized, ReasoningDisplay::Omitted],
        tools: true,
        parallel_tool_calls: true,
        vision_input: true,
        cache: CacheCapabilities {
            mode: CacheMode::ExplicitBreakpoints,
            max_breakpoints: 4,
            min_prefix_tokens: minimum_prefix_tokens,
            ttls: vec![CacheTtl::FiveMinutes],
            lookback_blocks: 20,
        },
        streaming_tool_args: true,
    }
}

fn compatible_default() -> ProviderCapabilities {
    ProviderCapabilities {
        context_window: None,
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
    use super::{capabilities_for, compatible_capabilities};

    #[test]
    fn a_compatible_anthropic_endpoint_reports_tools() {
        assert!(compatible_capabilities(None, false).tools);
    }

    #[test]
    fn effort_levels_match_the_model_generation() {
        for model in [
            "claude-opus-4-6",
            "claude-sonnet-4-6",
            "claude-opus-4-7",
            "claude-opus-4-8",
        ] {
            let levels = capabilities_for(model).efforts;
            assert!(levels.contains(&super::Effort::Max));
            assert_eq!(
                levels.contains(&super::Effort::Xhigh),
                !model.ends_with("-4-6")
            );
        }
    }

    #[test]
    fn current_models_have_a_million_token_context() {
        for model in [
            "claude-sonnet-5",
            "claude-sonnet-4-6",
            "claude-opus-4-6",
            "claude-opus-4-7",
            "claude-opus-4-8",
            "claude-mythos-preview",
            "claude-opus-5",
        ] {
            assert_eq!(
                capabilities_for(model).context_window,
                Some(1_000_000),
                "{model}"
            );
        }
        assert_eq!(
            capabilities_for("claude-haiku-4-5").context_window,
            Some(200_000)
        );
    }

    #[test]
    fn an_unknown_model_or_endpoint_has_no_invented_context_window() {
        assert_eq!(capabilities_for("claude-next").context_window, None);
        assert_eq!(compatible_capabilities(None, false).context_window, None);
        assert_eq!(compatible_capabilities(None, true).cache.max_breakpoints, 4);
    }
}
