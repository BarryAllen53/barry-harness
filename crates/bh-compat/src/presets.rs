use bh_types::{
    AuthStyle, ModelSource, Protocol, ProviderGroup, ProviderRoute, ProviderSpec, ReasoningStyle,
};

const OPEN_CODE_MODELS: &str = "https://opencode.ai/inference/v1/models";

fn live() -> ModelSource {
    ModelSource::Live {
        path: "/models".to_owned(),
        list_key: "data".to_owned(),
        id_key: "id".to_owned(),
        label_key: Some("name".to_owned()),
    }
}

fn gateway(id: &str, name: &str, base_url: &str) -> ProviderSpec {
    ProviderSpec {
        id: id.to_owned(),
        name: name.to_owned(),
        group: ProviderGroup::Gateway,
        base_url: base_url.to_owned(),
        protocol: Protocol::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: Vec::new(),
        models: live(),
        static_models: Vec::new(),
        models_dev_key: None,
        reasoning: ReasoningStyle::None,
        reasoning_delta_fields: Vec::new(),
        credential_key: id.to_owned(),
        env_var: None,
        send_version: false,
        context_window: None,
        max_output: None,
        routes: Vec::new(),
        models_url: None,
        filter_models_by_protocol: false,
        session_header: None,
        notes_url: None,
    }
}

fn local(id: &str, name: &str, base_url: &str) -> ProviderSpec {
    ProviderSpec {
        group: ProviderGroup::Local,
        auth: AuthStyle::None,
        ..gateway(id, name, base_url)
    }
}

fn env(mut spec: ProviderSpec, variable: &str) -> ProviderSpec {
    spec.env_var = Some(variable.to_owned());
    spec
}

fn catalog(mut spec: ProviderSpec, key: &str) -> ProviderSpec {
    spec.models_dev_key = Some(key.to_owned());
    spec
}

fn notes(mut spec: ProviderSpec, url: &str) -> ProviderSpec {
    spec.notes_url = Some(url.to_owned());
    spec
}

fn session(mut spec: ProviderSpec, header: &str) -> ProviderSpec {
    spec.session_header = Some(header.to_owned());
    spec
}

fn reasoning_delta(mut spec: ProviderSpec, field: &str) -> ProviderSpec {
    spec.reasoning_delta_fields.push(field.to_owned());
    spec
}

fn effort_field(mut spec: ProviderSpec, field: &str) -> ProviderSpec {
    spec.reasoning = ReasoningStyle::EffortField(field.to_owned());
    spec
}

fn models_at(mut spec: ProviderSpec, url: &str) -> ProviderSpec {
    spec.models_url = Some(url.to_owned());
    spec
}

fn routed(mut spec: ProviderSpec, routes: &[(&str, &str)]) -> ProviderSpec {
    spec.routes = routes
        .iter()
        .map(|(api, base_url)| ProviderRoute {
            api: (*api).to_owned(),
            base_url: (*base_url).to_owned(),
        })
        .collect();
    spec
}

fn streamed(spec: ProviderSpec) -> ProviderSpec {
    effort_field(
        reasoning_delta(spec, "reasoning_content"),
        "reasoning_effort",
    )
}

pub fn ready() -> Vec<ProviderSpec> {
    let mut specs = gateways();
    specs.extend(open_code());
    specs.extend(open_code_go());
    specs.extend(open_kodo());
    specs.extend(refuseless());
    specs.extend(locals());
    specs
}

fn gateways() -> Vec<ProviderSpec> {
    vec![
        notes(
            env(
                reasoning_delta(
                    gateway("freebuff", "Freebuff", "http://127.0.0.1:8787/v1"),
                    "reasoning_content",
                ),
                "FREEBUFF_ROUTER_KEY",
            ),
            "https://github.com/yuzu-octopus/freebuff2api",
        ),
        notes(
            catalog(
                env(
                    reasoning_delta(
                        reasoning_delta(
                            gateway("openrouter", "OpenRouter", "https://openrouter.ai/api/v1"),
                            "reasoning",
                        ),
                        "reasoning_details",
                    ),
                    "OPENROUTER_API_KEY",
                ),
                "openrouter",
            ),
            "https://openrouter.ai/docs",
        ),
        notes(
            catalog(
                env(
                    gateway("groq", "Groq", "https://api.groq.com/openai/v1"),
                    "GROQ_API_KEY",
                ),
                "groq",
            ),
            "https://console.groq.com/docs",
        ),
        notes(
            reasoning_delta(
                catalog(
                    env(
                        gateway("deepseek", "DeepSeek", "https://api.deepseek.com/v1"),
                        "DEEPSEEK_API_KEY",
                    ),
                    "deepseek",
                ),
                "reasoning_content",
            ),
            "https://api-docs.deepseek.com",
        ),
        notes(
            catalog(
                env(
                    gateway("mistral", "Mistral", "https://api.mistral.ai/v1"),
                    "MISTRAL_API_KEY",
                ),
                "mistral",
            ),
            "https://docs.mistral.ai",
        ),
        notes(
            catalog(
                env(gateway("xai", "xAI", "https://api.x.ai/v1"), "XAI_API_KEY"),
                "xai",
            ),
            "https://docs.x.ai",
        ),
        notes(
            catalog(
                env(
                    gateway("together", "Together", "https://api.together.xyz/v1"),
                    "TOGETHER_API_KEY",
                ),
                "togetherai",
            ),
            "https://docs.together.ai",
        ),
    ]
}

fn open_code() -> Vec<ProviderSpec> {
    vec![notes(
        env(
            streamed(routed(
                models_at(
                    gateway(
                        "opencode",
                        "OpenCode",
                        "https://opencode.ai/inference/openai/v1",
                    ),
                    OPEN_CODE_MODELS,
                ),
                &[
                    ("messages", "https://opencode.ai/inference/anthropic"),
                    ("responses", "https://opencode.ai/inference/openai/v1"),
                ],
            )),
            "OPENCODE_API_KEY",
        ),
        "https://opencode.ai/docs/console/api/inference",
    )]
}

fn open_code_go() -> Vec<ProviderSpec> {
    vec![notes(
        env(
            streamed(session(
                routed(
                    models_at(
                        gateway(
                            "opencode-go",
                            "OpenCode Go",
                            "https://opencode.ai/inference/go/openai/v1",
                        ),
                        "https://opencode.ai/inference/go/v1/models",
                    ),
                    &[
                        ("messages", "https://opencode.ai/inference/go/anthropic"),
                        ("responses", "https://opencode.ai/inference/go/openai/v1"),
                    ],
                ),
                "x-opencode-session",
            )),
            "OPENCODE_API_KEY",
        ),
        "https://opencode.ai/docs/console/go",
    )]
}

fn open_kodo_claude() -> ProviderSpec {
    ProviderSpec {
        protocol: Protocol::AnthropicMessages,
        credential_key: "openkodo".to_owned(),
        models: ModelSource::Live {
            path: "/v1/models".to_owned(),
            list_key: "data".to_owned(),
            id_key: "id".to_owned(),
            label_key: Some("name".to_owned()),
        },
        ..gateway(
            "openkodo-anthropic",
            "OpenKodo Claude",
            "https://api.openkodo.ai",
        )
    }
}

fn open_kodo() -> Vec<ProviderSpec> {
    vec![
        notes(
            env(
                streamed(gateway(
                    "openkodo",
                    "OpenKodo",
                    "https://api.openkodo.ai/v1",
                )),
                "OPENKODO_API_KEY",
            ),
            "https://openkodo.ai",
        ),
        notes(
            env(open_kodo_claude(), "OPENKODO_API_KEY"),
            "https://openkodo.ai",
        ),
    ]
}

fn refuseless() -> Vec<ProviderSpec> {
    vec![notes(
        env(
            streamed(gateway(
                "refuseless",
                "Refuseless",
                "https://api.refuseless.com/v1",
            )),
            "REFUSELESS_API_KEY",
        ),
        "https://refuseless.com",
    )]
}

fn locals() -> Vec<ProviderSpec> {
    vec![
        notes(
            streamed(local("ollama", "Ollama", "http://127.0.0.1:11434/v1")),
            "https://github.com/ollama/ollama/blob/main/docs/openai.md",
        ),
        notes(
            local("lmstudio", "LM Studio", "http://127.0.0.1:1234/v1"),
            "https://lmstudio.ai/docs/api/openai-api",
        ),
    ]
}

pub fn find(id: &str) -> Option<ProviderSpec> {
    ready().into_iter().find(|spec| spec.id == id)
}

pub fn free_model_note(provider: &str) -> Option<&'static str> {
    (provider == "opencode")
        .then_some("Free models may only be available in OpenCode, not through an API key.")
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use bh_types::{AuthStyle, ModelSource, ProviderGroup};

    use super::{find, ready};

    #[test]
    fn freebuff_uses_the_local_router_and_a_separate_key() {
        let spec = find("freebuff").unwrap();
        assert_eq!(spec.base_url, "http://127.0.0.1:8787/v1");
        assert_eq!(spec.protocol, bh_types::Protocol::OpenAiChat);
        assert_eq!(spec.auth, AuthStyle::Bearer);
        assert_eq!(spec.env_var.as_deref(), Some("FREEBUFF_ROUTER_KEY"));
        assert!(spec.models_url.is_none());
        assert_eq!(spec.models, super::live());
    }

    #[test]
    fn every_preset_is_a_valid_spec() {
        for spec in ready() {
            spec.validate()
                .unwrap_or_else(|error| panic!("{}: {error}", spec.id));
        }
    }

    #[test]
    fn every_preset_lists_its_models_live_and_carries_no_typed_ids() {
        for spec in ready() {
            assert!(
                matches!(spec.models, ModelSource::Live { .. }),
                "{}",
                spec.id
            );
            assert!(spec.static_models.is_empty(), "{}", spec.id);
        }
    }

    #[test]
    fn preset_ids_are_unique_and_finds_resolve() {
        let specs = ready();
        let ids: HashSet<&str> = specs.iter().map(|spec| spec.id.as_str()).collect();
        assert_eq!(ids.len(), specs.len());
        for id in ids {
            assert!(find(id).is_some(), "{id}");
        }
        assert!(find("not-a-preset").is_none());
    }

    #[test]
    fn the_local_presets_need_no_key_and_every_remote_one_does() {
        for spec in ready() {
            match spec.group {
                ProviderGroup::Local => assert_eq!(spec.auth, AuthStyle::None),
                _ => assert_ne!(spec.auth, AuthStyle::None),
            }
        }
    }

    #[test]
    fn only_the_go_gateway_names_a_session_header() {
        let specs = ready();
        let with_session: Vec<&str> = specs
            .iter()
            .filter(|spec| spec.session_header.is_some())
            .map(|spec| spec.id.as_str())
            .collect();
        assert_eq!(with_session, ["opencode-go"]);
    }

    #[test]
    fn open_code_is_one_provider_with_three_families() {
        let expect = find("opencode").expect("the open code preset");
        let apis: Vec<&str> = expect
            .routes
            .iter()
            .map(|route| route.api.as_str())
            .collect();
        assert_eq!(apis, ["messages", "responses"]);
        assert_eq!(expect.base_url, "https://opencode.ai/inference/openai/v1");
        assert!(find("opencode-anthropic").is_none());
        assert!(find("opencode-responses").is_none());
        assert_eq!(
            expect.models_url.as_deref(),
            Some("https://opencode.ai/inference/v1/models")
        );
    }

    #[test]
    fn open_code_go_routes_its_three_families_to_the_go_endpoints() {
        let go = find("opencode-go").expect("the go preset");
        let routes: Vec<(&str, &str)> = go
            .routes
            .iter()
            .map(|route| (route.api.as_str(), route.base_url.as_str()))
            .collect();
        assert_eq!(
            routes,
            [
                ("messages", "https://opencode.ai/inference/go/anthropic"),
                ("responses", "https://opencode.ai/inference/go/openai/v1"),
            ]
        );
        assert_eq!(go.base_url, "https://opencode.ai/inference/go/openai/v1");
        assert_eq!(
            go.models_url.as_deref(),
            Some("https://opencode.ai/inference/go/v1/models")
        );
        assert_eq!(go.session_header.as_deref(), Some("x-opencode-session"));
        assert_ne!(go.credential_key, find("opencode").unwrap().credential_key);
        crate::build(&go, Some("sk-go"), Some("conversation-1"), false)
            .expect("the routed go provider starts");
    }

    #[test]
    fn only_open_code_free_models_carry_the_api_key_note() {
        assert!(super::free_model_note("opencode").is_some());
        assert!(super::free_model_note("opencode-go").is_none());
        assert!(super::free_model_note("openrouter").is_none());
    }
}
