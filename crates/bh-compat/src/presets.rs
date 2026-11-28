use bh_types::{AuthStyle, ModelSource, Protocol, ProviderGroup, ProviderSpec, ReasoningStyle};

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
        fallback_models: Vec::new(),
        models_dev_key: None,
        reasoning: ReasoningStyle::None,
        reasoning_delta_fields: Vec::new(),
        credential_key: id.to_owned(),
        env_var: None,
        send_version: false,
        context_window: None,
        max_output: None,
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

fn fallback(mut spec: ProviderSpec, models: &[&str]) -> ProviderSpec {
    spec.fallback_models = models.iter().map(|id| (*id).to_owned()).collect();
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

fn own_family_only(mut spec: ProviderSpec) -> ProviderSpec {
    spec.filter_models_by_protocol = true;
    spec
}

fn models_at(mut spec: ProviderSpec, url: &str) -> ProviderSpec {
    spec.models_url = Some(url.to_owned());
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
    specs.extend(locals());
    specs
}

fn gateways() -> Vec<ProviderSpec> {
    vec![
        notes(
            catalog(
                env(
                    gateway("openrouter", "OpenRouter", "https://openrouter.ai/api/v1"),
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
            fallback(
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
                &["deepseek-chat", "deepseek-reasoner"],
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

const OPEN_CODE_MODELS: &str = "https://opencode.ai/inference/v1/models";

fn open_code_anthropic() -> ProviderSpec {
    models_at(
        ProviderSpec {
            protocol: Protocol::AnthropicMessages,
            credential_key: "opencode".to_owned(),
            models_url: None,
            filter_models_by_protocol: true,
            models: ModelSource::Live {
                path: "/v1/models".to_owned(),
                list_key: "data".to_owned(),
                id_key: "id".to_owned(),
                label_key: Some("display_name".to_owned()),
            },
            ..gateway(
                "opencode-anthropic",
                "OpenCode Claude",
                "https://opencode.ai/inference/anthropic",
            )
        },
        OPEN_CODE_MODELS,
    )
}

fn open_code_responses() -> ProviderSpec {
    models_at(
        ProviderSpec {
            protocol: Protocol::OpenAiResponses,
            credential_key: "opencode".to_owned(),
            models_url: None,
            filter_models_by_protocol: true,
            models: ModelSource::Live {
                path: "/v1/models".to_owned(),
                list_key: "data".to_owned(),
                id_key: "id".to_owned(),
                label_key: Some("display_name".to_owned()),
            },
            ..gateway(
                "opencode-responses",
                "OpenCode GPT",
                "https://opencode.ai/inference/openai/v1",
            )
        },
        OPEN_CODE_MODELS,
    )
}

fn open_code() -> Vec<ProviderSpec> {
    vec![
        notes(
            env(
                own_family_only(streamed(models_at(
                    gateway(
                        "opencode",
                        "OpenCode",
                        "https://opencode.ai/inference/openai/v1",
                    ),
                    OPEN_CODE_MODELS,
                ))),
                "OPENCODE_API_KEY",
            ),
            "https://opencode.ai/docs/console/api/inference",
        ),
        notes(
            env(open_code_anthropic(), "OPENCODE_API_KEY"),
            "https://opencode.ai/docs/console/api/inference",
        ),
        notes(
            env(open_code_responses(), "OPENCODE_API_KEY"),
            "https://opencode.ai/docs/console/api/inference",
        ),
    ]
}

fn open_code_go() -> Vec<ProviderSpec> {
    vec![notes(
        env(
            streamed(session(
                gateway(
                    "opencode-go",
                    "OpenCode Go",
                    "https://opencode.ai/inference/go/openai/v1",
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
            "https://api.openkodo.dev",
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
                    "https://api.openkodo.dev/v1",
                )),
                "OPENKODO_API_KEY",
            ),
            "https://openkodo.dev",
        ),
        notes(
            env(open_kodo_claude(), "OPENKODO_API_KEY"),
            "https://openkodo.dev",
        ),
    ]
}

fn locals() -> Vec<ProviderSpec> {
    vec![
        notes(
            fallback(
                local("ollama", "Ollama", "http://127.0.0.1:11434/v1"),
                &["llama3.2"],
            ),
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

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use bh_types::{AuthStyle, ProviderGroup};

    use super::{find, ready};

    #[test]
    fn every_preset_is_a_valid_spec() {
        for spec in ready() {
            spec.validate()
                .unwrap_or_else(|error| panic!("{}: {error}", spec.id));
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
    fn the_opencode_entries_filter_models_to_their_own_family() {
        let specs = ready();
        let filtered: Vec<&str> = specs
            .iter()
            .filter(|spec| spec.filter_models_by_protocol)
            .map(|spec| spec.id.as_str())
            .collect();
        assert_eq!(
            filtered,
            ["opencode", "opencode-anthropic", "opencode-responses"]
        );
        let keys: HashSet<&str> = specs
            .iter()
            .filter(|spec| spec.id.starts_with("opencode"))
            .map(|spec| spec.credential_key.as_str())
            .collect();
        assert_eq!(keys, HashSet::from(["opencode", "opencode-go"]));
    }
}
