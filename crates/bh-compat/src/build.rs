use std::sync::Arc;

use bh_anthropic::{
    AnthropicAuth, AnthropicConfig, AnthropicProvider, Timeouts as AnthropicTimeouts,
};
use bh_openai::{
    OpenAiAuth, OpenAiConfig, OpenAiProtocol, OpenAiProvider, Timeouts as OpenAiTimeouts,
};
use bh_provider::{
    ApiKey, CacheCapabilities, CacheMode, Provider, ProviderCapabilities, ProviderError,
    ReasoningDisplay, RetryPolicy,
};
use bh_types::{AuthStyle, Effort, Protocol, ProviderKind, ProviderSpec, ReasoningStyle};

use crate::canonical_origin;

const DEFAULT_MAX_OUTPUT: u32 = 32_000;

pub fn build(
    spec: &ProviderSpec,
    key: Option<&str>,
    session: Option<&str>,
    cache_hints: bool,
) -> Result<Arc<dyn Provider>, ProviderError> {
    spec.validate()
        .map_err(|error| ProviderError::InvalidRequest {
            reason: error.to_string(),
        })?;
    if !spec.routes.is_empty() {
        return Ok(Arc::new(crate::route::CatalogProvider {
            fallback: single(spec, key, session, cache_hints, &[])?,
            spec: spec.clone(),
            key: key.map(|value| ApiKey::new(value.to_owned())).transpose()?,
            session: session.map(str::to_owned),
            cache_hints,
        }));
    }
    single(spec, key, session, cache_hints, &[])
}

pub fn build_for_model(
    spec: &ProviderSpec,
    key: Option<&str>,
    session: Option<&str>,
    cache_hints: bool,
    api: Option<&str>,
    tools: Option<bool>,
    efforts: &[Effort],
) -> Result<Arc<dyn Provider>, ProviderError> {
    spec.validate()
        .map_err(|error| invalid(&error.to_string()))?;
    let inner = if spec.routes.is_empty() {
        single(spec, key, session, cache_hints, efforts)?
    } else {
        let api = api.ok_or_else(|| invalid("Refresh the model list to determine its API."))?;
        let protocol =
            crate::route::protocol_for_api(api).ok_or_else(|| invalid("Unsupported model API."))?;
        let endpoint = spec
            .routes
            .iter()
            .find(|route| route.api == api)
            .map(|route| &route.base_url)
            .or_else(|| (protocol == spec.protocol).then_some(&spec.base_url))
            .ok_or_else(|| invalid("No endpoint is configured for the selected model API."))?;
        let variant = ProviderSpec {
            protocol,
            base_url: endpoint.clone(),
            routes: vec![],
            ..spec.clone()
        };
        single(&variant, key, session, cache_hints, efforts)?
    };
    if tools == Some(false) {
        return Ok(Arc::new(crate::route::TextToolProvider { inner }));
    }
    Ok(inner)
}

fn single(
    spec: &ProviderSpec,
    key: Option<&str>,
    session: Option<&str>,
    cache_hints: bool,
    efforts: &[Effort],
) -> Result<Arc<dyn Provider>, ProviderError> {
    let origin = canonical_origin(&spec.base_url);
    let reasoning = if efforts == [Effort::None] {
        ReasoningStyle::None
    } else if !efforts.is_empty()
        && spec.reasoning == ReasoningStyle::None
        && spec.group != bh_types::ProviderGroup::Custom
    {
        match spec.id.as_str() {
            "vercel" | "openrouter" => ReasoningStyle::NestedEffort("reasoning.effort".to_owned()),
            _ => ReasoningStyle::EffortField("reasoning_effort".to_owned()),
        }
    } else {
        spec.reasoning.clone()
    };
    let mut capabilities = spec_capabilities(spec, &reasoning);
    if let Some(caps) = &mut capabilities
        && !efforts.is_empty()
    {
        caps.efforts = efforts.to_vec();
    }
    let extra_headers = extra_headers(spec, session);
    match spec.protocol {
        Protocol::OpenAiChat | Protocol::OpenAiResponses => {
            let config = OpenAiConfig {
                base_url: spec.base_url.clone(),
                protocol: openai_protocol(spec.protocol),
                auth: openai_auth(spec, key)?,
                extra_headers: extra_headers.clone(),
                reasoning,
                reasoning_delta_fields: spec.reasoning_delta_fields.clone(),
                token_limit: bh_openai::TokenLimitField::MaxTokens,
                kind: ProviderKind::Compatible,
                origin,
                capabilities_override: capabilities,
                retry: RetryPolicy::default(),
                timeouts: OpenAiTimeouts::default(),
            };
            OpenAiProvider::new(&config).map(|provider| Arc::new(provider) as Arc<dyn Provider>)
        }
        Protocol::AnthropicMessages => {
            let auth = match spec.auth {
                AuthStyle::Bearer => AnthropicAuth::Bearer,
                AuthStyle::XApiKey => AnthropicAuth::XApiKey,
                AuthStyle::Header { .. } => {
                    return Err(invalid(
                        "the Anthropic protocol has no configurable auth header",
                    ));
                }
                AuthStyle::None => {
                    return Err(invalid("the Anthropic protocol always needs a key"));
                }
            };
            let key = key.ok_or_else(|| invalid("a key is required for this provider"))?;
            let config = AnthropicConfig {
                base_url: spec.base_url.clone(),
                retry: RetryPolicy::default(),
                timeouts: AnthropicTimeouts::default(),
                kind: ProviderKind::Compatible,
                origin,
                auth,
                extra_headers: extra_headers.clone(),
                send_version: spec.send_version,
                cache_hints,
                capabilities_override: capabilities,
            };
            let api_key = ApiKey::new(key.to_owned())?;
            AnthropicProvider::new(&api_key, &config)
                .map(|provider| Arc::new(provider) as Arc<dyn Provider>)
        }
    }
}

fn extra_headers(spec: &ProviderSpec, session: Option<&str>) -> Vec<(String, String)> {
    let mut headers = spec.extra_headers.clone();
    if let Some(name) = &spec.session_header {
        let value = session.map_or_else(|| run_id().to_owned(), str::to_owned);
        headers.push((name.clone(), value));
    }
    headers
}

fn run_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        format!("{nanos:032x}")
    })
}

fn openai_protocol(protocol: Protocol) -> OpenAiProtocol {
    match protocol {
        Protocol::OpenAiChat => OpenAiProtocol::Chat,
        _ => OpenAiProtocol::Responses,
    }
}

fn openai_auth(spec: &ProviderSpec, key: Option<&str>) -> Result<OpenAiAuth, ProviderError> {
    match &spec.auth {
        AuthStyle::Bearer => Ok(OpenAiAuth::ApiKey(
            key.ok_or_else(|| invalid("a key is required for this provider"))?
                .to_owned(),
        )),
        AuthStyle::Header { name } => Ok(OpenAiAuth::Header {
            name: name.clone(),
            key: key
                .ok_or_else(|| invalid("a key is required for this provider"))?
                .to_owned(),
        }),
        AuthStyle::None => Ok(OpenAiAuth::None),
        AuthStyle::XApiKey => Err(invalid(
            "the x-api-key style is only used with the Anthropic protocol",
        )),
    }
}

fn spec_capabilities(
    spec: &ProviderSpec,
    reasoning: &ReasoningStyle,
) -> Option<ProviderCapabilities> {
    let reasons = *reasoning != ReasoningStyle::None;
    if spec.context_window.is_none() && spec.max_output.is_none() && !reasons {
        return None;
    }
    let efforts = match reasoning {
        ReasoningStyle::None => Vec::new(),
        ReasoningStyle::ThinkingToggle(_) => {
            vec![Effort::None, Effort::Low, Effort::Medium, Effort::High]
        }
        ReasoningStyle::EffortField(_) | ReasoningStyle::NestedEffort(_) => {
            vec![Effort::Low, Effort::Medium, Effort::High]
        }
    };
    let reasoning_display = if reasons {
        vec![ReasoningDisplay::Summarized, ReasoningDisplay::Omitted]
    } else {
        Vec::new()
    };
    Some(ProviderCapabilities {
        context_window: spec.context_window.map(u64::from),
        max_output_tokens: spec.max_output.unwrap_or(DEFAULT_MAX_OUTPUT),
        efforts,
        reasoning_display,
        tools: false,
        parallel_tool_calls: false,
        vision_input: true,
        cache: CacheCapabilities {
            mode: CacheMode::ExplicitBreakpoints,
            max_breakpoints: 0,
            min_prefix_tokens: 0,
            ttls: Vec::new(),
            lookback_blocks: 0,
        },
        streaming_tool_args: false,
    })
}

fn invalid(reason: &str) -> ProviderError {
    ProviderError::InvalidRequest {
        reason: reason.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use bh_types::{
        AuthStyle, Effort, ModelSource, Protocol, ProviderGroup, ProviderSpec, ReasoningStyle,
    };

    use super::build;

    #[test]
    fn routed_models_use_only_known_protocols_and_honor_tool_support() {
        let spec = crate::presets::find("opencode").unwrap();
        for api in ["messages", "responses", "chat-completions"] {
            let provider = super::build_for_model(
                &spec,
                Some("test-key"),
                None,
                true,
                Some(api),
                Some(false),
                &[],
            )
            .unwrap();
            let capabilities = provider.capabilities("model");
            assert!(!capabilities.tools);
            assert!(!capabilities.parallel_tool_calls);
            assert!(!capabilities.streaming_tool_args);
        }
        for api in [None, Some("unknown")] {
            assert!(
                super::build_for_model(&spec, Some("test-key"), None, true, api, None, &[])
                    .is_err()
            );
        }
    }

    #[test]
    fn every_ready_preset_resolves_a_usable_cache_policy() {
        let presets = crate::presets::ready();
        assert_ne!(presets.len(), 0);
        for preset in presets {
            let key = (preset.auth != AuthStyle::None).then_some("test-key");
            let provider = super::build_for_model(
                &preset,
                key,
                Some("session"),
                true,
                Some("chat-completions"),
                None,
                &[],
            )
            .unwrap();
            let cache = provider.capabilities("model").cache;
            if preset.group == ProviderGroup::Local {
                assert_eq!(
                    cache.mode,
                    bh_provider::CacheMode::ProviderManaged,
                    "{}",
                    preset.id
                );
            }
            if cache.mode == bh_provider::CacheMode::ExplicitBreakpoints {
                assert!(cache.max_breakpoints > 0, "{}", preset.id);
            }
        }
    }

    fn build_for_test(
        spec: &ProviderSpec,
        key: Option<&str>,
    ) -> Result<std::sync::Arc<dyn bh_provider::Provider>, bh_provider::ProviderError> {
        build(spec, key, None, false)
    }

    fn spec(protocol: Protocol, auth: AuthStyle, base_url: &str) -> ProviderSpec {
        ProviderSpec {
            id: "example".to_owned(),
            name: "Example".to_owned(),
            group: ProviderGroup::Gateway,
            base_url: base_url.to_owned(),
            protocol,
            auth,
            extra_headers: Vec::new(),
            models: ModelSource::Static,
            static_models: vec!["a-model".to_owned()],
            models_dev_key: None,
            reasoning: ReasoningStyle::None,
            reasoning_delta_fields: Vec::new(),
            credential_key: "example".to_owned(),
            env_var: None,
            send_version: true,
            context_window: None,
            max_output: None,
            routes: Vec::new(),
            models_url: None,
            filter_models_by_protocol: false,
            session_header: None,
            notes_url: None,
        }
    }

    #[test]
    fn every_protocol_builds_a_compatible_provider() {
        let chat = build_for_test(
            &spec(
                Protocol::OpenAiChat,
                AuthStyle::Bearer,
                "https://api.example.com/v1",
            ),
            Some("sk-1"),
        )
        .expect("an openai chat provider starts");
        assert_eq!(chat.kind(), bh_types::ProviderKind::Compatible);
        let responses = build_for_test(
            &spec(
                Protocol::OpenAiResponses,
                AuthStyle::Header {
                    name: "x-api-key".to_owned(),
                },
                "https://api.example.com/v1",
            ),
            Some("sk-1"),
        )
        .expect("an openai responses provider starts");
        assert_eq!(responses.kind(), bh_types::ProviderKind::Compatible);
        let messages = build_for_test(
            &spec(
                Protocol::AnthropicMessages,
                AuthStyle::XApiKey,
                "https://api.example.com",
            ),
            Some("sk-1"),
        )
        .expect("an anthropic messages provider starts");
        assert_eq!(messages.kind(), bh_types::ProviderKind::Compatible);
    }

    #[test]
    fn a_keyless_remote_is_never_used_and_an_unknown_auth_style_is_refused() {
        let unauthenticated = build_for_test(
            &spec(
                Protocol::OpenAiChat,
                AuthStyle::None,
                "https://api.example.com/v1",
            ),
            None,
        );
        assert!(unauthenticated.is_err());
        let mismatched = build_for_test(
            &spec(
                Protocol::AnthropicMessages,
                AuthStyle::Header {
                    name: "x-key".to_owned(),
                },
                "https://api.example.com",
            ),
            Some("sk-1"),
        );
        assert!(mismatched.is_err());
        let missing_key = build_for_test(
            &spec(
                Protocol::OpenAiChat,
                AuthStyle::Bearer,
                "https://api.example.com/v1",
            ),
            None,
        );
        assert!(missing_key.is_err());
    }

    #[test]
    fn a_session_header_carries_a_generated_id_and_a_reserved_name_is_refused() {
        let mut spec = spec(
            Protocol::OpenAiChat,
            AuthStyle::Bearer,
            "https://api.example.com/v1",
        );
        spec.session_header = Some("x-opencode-session".to_owned());
        let headers = super::extra_headers(&spec, Some("conversation-7"));
        let session = headers
            .iter()
            .find(|(name, _)| name == "x-opencode-session")
            .expect("the session header is added");
        assert_eq!(session.1, "conversation-7");
        let bare = super::extra_headers(&spec, None);
        let generated = &bare
            .iter()
            .find(|(name, _)| name == "x-opencode-session")
            .expect("the session header is added")
            .1;
        assert_eq!(generated, super::run_id());
        build_for_test(&spec, Some("sk-1")).expect("a provider starts");
        spec.session_header = Some("authorization".to_owned());
        assert!(build_for_test(&spec, Some("sk-1")).is_err());
        spec.session_header = Some("host".to_owned());
        assert!(build_for_test(&spec, Some("sk-1")).is_err());
    }

    #[test]
    fn declared_limits_become_the_capabilities() {
        let mut declared = spec(
            Protocol::OpenAiChat,
            AuthStyle::Bearer,
            "https://api.example.com/v1",
        );
        declared.context_window = Some(1_000_000);
        declared.max_output = Some(64_000);
        declared.reasoning = ReasoningStyle::EffortField("reasoning_effort".to_owned());
        let provider = build_for_test(&declared, Some("sk-1")).expect("a provider starts");
        let capabilities = provider.capabilities("anything");
        assert_eq!(
            capabilities.cache.mode,
            bh_provider::CacheMode::AutomaticPrefixWithKey
        );
        assert_eq!(capabilities.context_window, Some(1_000_000));
        assert_eq!(capabilities.max_output_tokens, 64_000);
        assert_eq!(
            capabilities.efforts,
            [Effort::Low, Effort::Medium, Effort::High]
        );
        declared.reasoning = ReasoningStyle::ThinkingToggle("thinking".to_owned());
        let toggled = build_for_test(&declared, Some("sk-1")).expect("a provider starts");
        assert_eq!(
            toggled.capabilities("anything").efforts,
            [Effort::None, Effort::Low, Effort::Medium, Effort::High]
        );
        let default = build_for_test(
            &spec(
                Protocol::OpenAiChat,
                AuthStyle::Bearer,
                "https://api.example.com/v1",
            ),
            Some("sk-1"),
        )
        .expect("a provider starts");
        assert_eq!(default.capabilities("anything").context_window, None);
    }
}
