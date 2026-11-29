use serde::Serialize;

use crate::ipc::{
    KeySource, ListState, ModelInfo, ProviderInfo, ProviderStatus, Settings, SignInStatus,
};

pub fn value(command: &str, args: &impl Serialize) -> Option<serde_json::Value> {
    let json = match command {
        "settings_get" => serde_json::to_value(Settings::default()),
        "settings_set" => serde_json::to_value(saved_settings(args)),
        "credential_state" => serde_json::to_value(statuses()),
        "providers_list" => serde_json::to_value(providers()),
        "models_list" | "models_refresh" => serde_json::to_value(models()),
        "provider_status" => serde_json::to_value(provider_status()),
        _ => return None,
    };
    json.ok()
}

fn saved_settings(args: &impl Serialize) -> Settings {
    serde_json::to_value(args)
        .ok()
        .and_then(|payload| payload.get("settings").cloned())
        .and_then(|settings| serde_json::from_value(settings).ok())
        .unwrap_or_default()
}

fn statuses() -> Vec<SignInStatus> {
    ["anthropic", "openai", "gemini"]
        .into_iter()
        .map(|provider| SignInStatus {
            provider: provider.to_owned(),
            signed_in: false,
            account_label: None,
            expires_at: None,
            has_api_key: false,
        })
        .collect()
}

const PREVIEW_MODELS: [(&str, &str, &str, &str, &str, u32, bool); 30] = [
    (
        "opencode-go",
        "OpenCode Go",
        "DeepSeek",
        "deepseek-v4-pro",
        "DeepSeek V4 Pro",
        1_000_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "DeepSeek",
        "deepseek-v4-flash",
        "DeepSeek V4 Flash",
        1_000_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "DeepSeek",
        "deepseek-r2",
        "DeepSeek R2",
        256_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "GLM",
        "glm-5",
        "GLM 5",
        200_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "GLM",
        "glm-5-air",
        "GLM 5 Air",
        128_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "GLM",
        "glm-4.7",
        "GLM 4.7",
        128_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "Kimi",
        "kimi-k3",
        "Kimi K3",
        512_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "Kimi",
        "kimi-k2-thinking",
        "Kimi K2 Thinking",
        256_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "Qwen",
        "qwen3-max",
        "Qwen3 Max",
        262_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "Qwen",
        "qwen3-coder-plus",
        "Qwen3 Coder Plus",
        1_000_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "Qwen",
        "qwen3-coder-flash",
        "Qwen3 Coder Flash",
        1_000_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "MiniMax",
        "minimax-m3",
        "MiniMax M3",
        1_000_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "MiniMax",
        "minimax-m2.5",
        "MiniMax M2.5",
        204_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "DeepSeek",
        "deepseek-v3.2",
        "DeepSeek V3.2",
        128_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "GLM",
        "glm-4.6v",
        "GLM 4.6V",
        128_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "Kimi",
        "kimi-k2",
        "Kimi K2",
        128_000,
        false,
    ),
    (
        "opencode",
        "OpenCode",
        "Big Pickle",
        "big-pickle",
        "Big Pickle",
        200_000,
        true,
    ),
    (
        "opencode",
        "OpenCode",
        "Grok",
        "grok-code-fast-2",
        "Grok Code Fast 2",
        256_000,
        true,
    ),
    (
        "opencode",
        "OpenCode",
        "GLM",
        "glm-5-free",
        "GLM 5 Free",
        200_000,
        true,
    ),
    (
        "opencode",
        "OpenCode",
        "Claude",
        "claude-sonnet-5-5",
        "Claude Sonnet 5.5",
        1_000_000,
        false,
    ),
    (
        "opencode", "OpenCode", "GPT", "gpt-5.5", "GPT 5.5", 400_000, false,
    ),
    (
        "openrouter",
        "OpenRouter",
        "Llama",
        "meta-llama/llama-4-maverick",
        "Llama 4 Maverick",
        1_000_000,
        false,
    ),
    (
        "openrouter",
        "OpenRouter",
        "Mistral",
        "mistralai/mistral-large-3",
        "Mistral Large 3",
        128_000,
        false,
    ),
    (
        "openrouter",
        "OpenRouter",
        "Qwen",
        "qwen/qwen3-coder:free",
        "Qwen3 Coder",
        262_000,
        true,
    ),
    (
        "openrouter",
        "OpenRouter",
        "DeepSeek",
        "deepseek/deepseek-r2:free",
        "DeepSeek R2",
        128_000,
        true,
    ),
    (
        "anthropic",
        "",
        "Claude",
        "claude-opus-5-5",
        "Claude Opus 5.5",
        1_000_000,
        false,
    ),
    (
        "anthropic",
        "",
        "Claude",
        "claude-sonnet-5-5",
        "Claude Sonnet 5.5",
        1_000_000,
        false,
    ),
    (
        "anthropic",
        "",
        "Claude",
        "claude-haiku-5",
        "Claude Haiku 5",
        200_000,
        false,
    ),
    (
        "gemini",
        "",
        "Gemini",
        "gemini-3-pro",
        "Gemini 3 Pro",
        1_000_000,
        false,
    ),
    (
        "gemini",
        "",
        "Gemini",
        "gemini-3-flash",
        "Gemini 3 Flash",
        1_000_000,
        false,
    ),
];

fn models() -> Vec<ModelInfo> {
    PREVIEW_MODELS
        .iter()
        .map(
            |&(provider, provider_name, family, id, label, context, free)| ModelInfo {
                provider: provider.to_owned(),
                provider_name: provider_name.to_owned(),
                group: String::new(),
                family: family.to_owned(),
                id: id.to_owned(),
                label: label.to_owned(),
                free,
                note: (free && provider == "opencode")
                    .then(|| "May return 429 through an API key".to_owned()),
                stale: matches!(provider, "openrouter" | "gemini"),
                efforts: Vec::new(),
                context_window: Some(context),
                max_output: None,
                tools: Some(true),
            },
        )
        .collect()
}

fn provider_status() -> Vec<ProviderStatus> {
    [
        ("opencode-go", "OpenCode Go", ListState::Ok, None),
        ("opencode", "OpenCode", ListState::Ok, None),
        (
            "openrouter",
            "OpenRouter",
            ListState::Stale,
            Some("The list could not be refreshed. Showing the last one that loaded."),
        ),
        (
            "anthropic",
            "",
            ListState::Ok,
            Some("Using your saved API key because the sign-in was revoked."),
        ),
        (
            "openai",
            "",
            ListState::NeedsLogin,
            Some("Your sign-in was refused. Sign in again to list models."),
        ),
        (
            "gemini",
            "",
            ListState::NeedsLogin,
            Some("Your sign-in expired. Showing the last list that loaded."),
        ),
        (
            "ollama",
            "Ollama",
            ListState::Error,
            Some("The model list request failed. Check your connection and try again."),
        ),
        ("lmstudio", "LM Studio", ListState::Ok, None),
    ]
    .into_iter()
    .map(|(provider, provider_name, state, message)| ProviderStatus {
        provider: provider.to_owned(),
        provider_name: provider_name.to_owned(),
        state,
        message: message.map(str::to_owned),
    })
    .collect()
}

fn providers() -> Vec<ProviderInfo> {
    let built_in = ["anthropic", "openai", "gemini", "antigravity"]
        .into_iter()
        .map(|id| (id, "builtin", None));
    let configurable = [
        ("opencode", Some(KeySource::Stored)),
        ("openrouter", Some(KeySource::Environment)),
        ("ollama", Some(KeySource::NotNeeded)),
        ("together", None),
    ]
    .into_iter()
    .map(|(id, source)| (id, "configurable", source));
    built_in
        .chain(configurable)
        .map(|(id, kind, key_source)| ProviderInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            group: "lab".to_owned(),
            protocol: "built_in".to_owned(),
            base_url: String::new(),
            enabled: true,
            key_source,
            kind: kind.to_owned(),
        })
        .collect()
}
