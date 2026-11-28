#![allow(clippy::needless_pass_by_value)]

use std::sync::Arc;

use bh_anthropic::{AnthropicConfig, AnthropicProvider};
use bh_antigravity::{AntigravityConfig, AntigravityProvider};
use bh_auth::{
    AuthErrorKind, CompatCredential, Credential, CredentialStore, Mode, ProviderId, Tokens,
};
use bh_compat::{KeyState, canonical_origin, key_for, presets};
use bh_config::Settings;
use bh_gemini::{GeminiConfig, GeminiProvider};
use bh_openai::{OpenAiConfig, OpenAiProvider};
use bh_provider::{ApiKey, Provider};
use bh_types::{ErrorCode, ProviderGroup, ProviderSpec, UserAction, ipc::ErrorEnvelope};
use serde::Serialize;
use tauri::State;

use crate::commands::AppState;

pub const ANTHROPIC_KEY_VARIABLE: &str = "ANTHROPIC_API_KEY";
pub const OPENAI_KEY_VARIABLE: &str = "OPENAI_API_KEY";
pub const GEMINI_KEY_VARIABLE: &str = "GEMINI_API_KEY";
pub const ANTIGRAVITY: &str = "antigravity";

const BUILT_IN: [(&str, &str); 4] = [
    ("anthropic", "Anthropic"),
    ("openai", "OpenAI"),
    ("gemini", "Google"),
    (ANTIGRAVITY, "Antigravity"),
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub group: String,
    pub protocol: String,
    pub base_url: String,
    pub enabled: bool,
    pub has_key: bool,
    pub key_source: Option<KeySource>,
    pub kind: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySource {
    Stored,
    Environment,
    NotNeeded,
}

pub fn built_in_name(id: &str) -> Option<&'static str> {
    BUILT_IN
        .iter()
        .find(|(built_in, _)| *built_in == id)
        .map(|(_, name)| *name)
}

fn source_of(stored: &KeyState, in_environment: bool) -> Option<KeySource> {
    match stored {
        KeyState::Usable(_) => Some(KeySource::Stored),
        KeyState::NotNeeded => Some(KeySource::NotNeeded),
        KeyState::Missing => in_environment.then_some(KeySource::Environment),
        KeyState::WrongOrigin => None,
    }
}

pub fn key_source(state: &AppState, spec: &ProviderSpec) -> Option<KeySource> {
    let stored = state
        .store()
        .get_compat(&spec.credential_key)
        .ok()
        .flatten();
    let in_environment = spec.env_var.as_deref().and_then(environment_key).is_some();
    source_of(&key_for(spec, stored.as_ref()), in_environment)
}

pub fn is_listed(settings: &Settings, id: &str, source: Option<KeySource>) -> bool {
    if settings.enabled_providers.iter().any(|entry| entry == id) {
        return true;
    }
    if settings.disabled_providers.iter().any(|entry| entry == id) {
        return false;
    }
    settings.provider == id || matches!(source, Some(KeySource::Stored | KeySource::NotNeeded))
}

pub fn spec_for(settings: &Settings, id: &str) -> Option<ProviderSpec> {
    settings
        .custom_providers
        .iter()
        .find(|spec| spec.id == id)
        .cloned()
        .or_else(|| presets::find(id))
        .filter(|spec| spec.id == id)
}

pub fn adopt(settings: &mut Settings) {
    let id = settings.provider.clone();
    if id == ANTIGRAVITY || provider_id(&id).is_some() || spec_for(settings, &id).is_some() {
        if !settings.enabled_providers.contains(&id) {
            settings.enabled_providers.push(id.clone());
        }
        settings.disabled_providers.retain(|entry| *entry != id);
    }
}

pub fn provider_group(id: &str) -> &'static str {
    match id {
        "anthropic" | "openai" | "gemini" => "lab",
        ANTIGRAVITY => "local",
        _ => "custom",
    }
}

fn group_name(group: ProviderGroup) -> &'static str {
    match group {
        ProviderGroup::Gateway => "gateway",
        ProviderGroup::Lab => "lab",
        ProviderGroup::Local => "local",
        ProviderGroup::Custom => "custom",
    }
}

fn protocol_name(spec: &ProviderSpec) -> &'static str {
    match spec.protocol {
        bh_types::Protocol::OpenAiChat => "openai_chat",
        bh_types::Protocol::OpenAiResponses => "openai_responses",
        bh_types::Protocol::AnthropicMessages => "anthropic_messages",
    }
}

pub fn provider_id(id: &str) -> Option<ProviderId> {
    match id {
        "anthropic" => Some(ProviderId::Anthropic),
        "openai" => Some(ProviderId::OpenAi),
        "gemini" => Some(ProviderId::Gemini),
        _ => None,
    }
}

fn not_configured(id: &str) -> ErrorEnvelope {
    let message = if bh_config::is_provider_id(id) {
        format!("Provider '{id}' is not configured.")
    } else {
        "The selected provider is not configured.".to_owned()
    };
    ErrorEnvelope {
        code: ErrorCode::InvalidRequest,
        message,
        retryable: false,
        user_action: None,
        request_id: None,
        correlation_id: "provider".to_owned(),
    }
}

pub async fn resolve(
    settings: &Settings,
    store: &CredentialStore,
    conversation: &str,
) -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    if settings.provider == ANTIGRAVITY {
        return antigravity().await;
    }
    match provider_id(&settings.provider) {
        Some(id) => built_in(id, store).await,
        None => compatible(settings, store, &settings.provider, conversation),
    }
}

async fn built_in(
    id: ProviderId,
    store: &CredentialStore,
) -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    let (oauth, unrefreshable) = match bh_auth::usable_tokens(store, id).await {
        Ok(tokens) => (tokens, None),
        Err(error) if error.kind == AuthErrorKind::Configuration => {
            tracing::info!(
                provider = ?id,
                "the stored sign-in cannot be refreshed, trying the API key instead"
            );
            (None, Some(error))
        }
        Err(error) => return Err(envelope(error.kind, error.message)),
    };
    let api_key = store
        .get(id, Mode::ApiKey)
        .map_err(|error| envelope(error.kind, error.message))?;
    let resolved = match id {
        ProviderId::Anthropic => anthropic(oauth, api_key),
        ProviderId::OpenAi => openai(oauth, api_key),
        ProviderId::Gemini => gemini(oauth, api_key),
    };
    match (resolved, unrefreshable) {
        (Err(missing), Some(error)) if missing.code == ErrorCode::AuthMissing => {
            Err(envelope(error.kind, error.message))
        }
        (resolved, _) => resolved,
    }
}

fn compatible(
    settings: &Settings,
    store: &CredentialStore,
    id: &str,
    conversation: &str,
) -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    let Some(spec) = spec_for(settings, id) else {
        return Err(not_configured(id));
    };
    let stored = store
        .get_compat(&spec.credential_key)
        .map_err(|error| envelope(error.kind, error.message))?;
    let key = provider_key(&spec, stored.as_ref())?;
    bh_compat::build(&spec, key.as_deref(), Some(conversation)).map_err(provider_envelope)
}

fn provider_key(
    spec: &ProviderSpec,
    stored: Option<&CompatCredential>,
) -> Result<Option<String>, ErrorEnvelope> {
    match key_for(spec, stored) {
        KeyState::Usable(key) => Ok(Some(key)),
        KeyState::NotNeeded => Ok(None),
        KeyState::Missing => match spec.env_var.as_deref().and_then(environment_key) {
            Some(key) => Ok(Some(key)),
            None => Err(ErrorEnvelope {
                code: ErrorCode::AuthMissing,
                message: format!(
                    "No API key is stored for {}. Add one in Settings, or set {}.",
                    spec.name,
                    spec.env_var
                        .as_deref()
                        .unwrap_or("its environment variable")
                ),
                retryable: false,
                user_action: Some(UserAction::AddApiKey),
                request_id: None,
                correlation_id: "auth".to_owned(),
            }),
        },
        KeyState::WrongOrigin => Err(ErrorEnvelope {
            code: ErrorCode::AuthMissing,
            message: format!(
                "The saved key for {} belongs to another host, so it was not sent. Save the key again for {}.",
                spec.name,
                canonical_origin(&spec.base_url).unwrap_or_else(|| spec.base_url.clone())
            ),
            retryable: false,
            user_action: Some(UserAction::AddApiKey),
            request_id: None,
            correlation_id: "auth".to_owned(),
        }),
    }
}

fn environment_key(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty())
}

fn anthropic(
    oauth: Option<Tokens>,
    api_key: Option<Credential>,
) -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    let config = AnthropicConfig::default();
    let provider = match (oauth, api_key) {
        (Some(tokens), _) if !tokens.access.is_empty() => {
            AnthropicProvider::with_oauth(&tokens.access, &config)
        }
        (_, Some(Credential::ApiKey(key))) => {
            AnthropicProvider::new(&ApiKey::new(key).map_err(provider_envelope)?, &config)
        }
        _ => match environment_key(ANTHROPIC_KEY_VARIABLE) {
            Some(key) => {
                AnthropicProvider::new(&ApiKey::new(key).map_err(provider_envelope)?, &config)
            }
            None => return Err(missing(ProviderId::Anthropic, ANTHROPIC_KEY_VARIABLE)),
        },
    };
    provider
        .map(|provider| Arc::new(provider) as Arc<dyn Provider>)
        .map_err(provider_envelope)
}

fn openai(
    oauth: Option<Tokens>,
    api_key: Option<Credential>,
) -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    let config = match (oauth, api_key) {
        (Some(tokens), _) if !tokens.access.is_empty() => chatgpt_config(&tokens)?,
        (_, Some(Credential::ApiKey(key))) => OpenAiConfig::api_key(&key),
        _ => match environment_key(OPENAI_KEY_VARIABLE) {
            Some(key) => OpenAiConfig::api_key(&key),
            None => return Err(missing(ProviderId::OpenAi, OPENAI_KEY_VARIABLE)),
        },
    };
    OpenAiProvider::new(&config)
        .map(|provider| Arc::new(provider) as Arc<dyn Provider>)
        .map_err(provider_envelope)
}

fn chatgpt_config(tokens: &Tokens) -> Result<OpenAiConfig, ErrorEnvelope> {
    let Some(account_id) = tokens.account_id.clone() else {
        return Err(ErrorEnvelope {
            code: ErrorCode::AuthInvalid,
            message: "The ChatGPT sign-in did not include an account id. Sign in to ChatGPT again."
                .to_owned(),
            retryable: false,
            user_action: Some(UserAction::AddApiKey),
            request_id: None,
            correlation_id: "auth".to_owned(),
        });
    };
    Ok(OpenAiConfig::chatgpt(&tokens.access, &account_id))
}

fn gemini(
    oauth: Option<Tokens>,
    api_key: Option<Credential>,
) -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    let config = match (oauth, api_key) {
        (Some(tokens), _) if !tokens.access.is_empty() => GeminiConfig::google(&tokens.access),
        (_, Some(Credential::ApiKey(key))) => GeminiConfig::api_key(&key),
        _ => match environment_key(GEMINI_KEY_VARIABLE) {
            Some(key) => GeminiConfig::api_key(&key),
            None => return Err(missing(ProviderId::Gemini, GEMINI_KEY_VARIABLE)),
        },
    };
    GeminiProvider::new(&config)
        .map(|provider| Arc::new(provider) as Arc<dyn Provider>)
        .map_err(provider_envelope)
}

async fn antigravity() -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    AntigravityProvider::connect(&AntigravityConfig::default())
        .await
        .map(|provider| Arc::new(provider) as Arc<dyn Provider>)
        .map_err(provider_envelope)
}

fn missing(provider: ProviderId, variable: &str) -> ErrorEnvelope {
    let name = match provider {
        ProviderId::Anthropic => "Anthropic",
        ProviderId::OpenAi => "OpenAI",
        ProviderId::Gemini => "Google",
    };
    ErrorEnvelope {
        code: ErrorCode::AuthMissing,
        message: format!(
            "No {name} credential is set. Add an API key or sign in from Settings, or set {variable}."
        ),
        retryable: false,
        user_action: Some(UserAction::AddApiKey),
        request_id: None,
        correlation_id: "auth".to_owned(),
    }
}

fn provider_envelope(error: bh_provider::ProviderError) -> ErrorEnvelope {
    let code = error.code();
    let message = match error {
        bh_provider::ProviderError::Reported { message, .. } => message,
        other => format!("The provider client could not start: {other}"),
    };
    ErrorEnvelope {
        code,
        message,
        retryable: false,
        user_action: code.user_action(),
        request_id: None,
        correlation_id: "provider".to_owned(),
    }
}

fn envelope(kind: AuthErrorKind, message: String) -> ErrorEnvelope {
    ErrorEnvelope {
        code: match kind {
            AuthErrorKind::Store => ErrorCode::Internal,
            AuthErrorKind::Provider | AuthErrorKind::StateMismatch => ErrorCode::AuthInvalid,
            _ => ErrorCode::AuthMissing,
        },
        message,
        retryable: false,
        user_action: None,
        request_id: None,
        correlation_id: "auth".to_owned(),
    }
}

fn settings_error(message: impl Into<String>) -> ErrorEnvelope {
    ErrorEnvelope {
        code: ErrorCode::InvalidRequest,
        message: message.into(),
        retryable: false,
        user_action: None,
        request_id: None,
        correlation_id: "settings".to_owned(),
    }
}

fn built_in_key_source(state: &AppState, id: &str) -> Option<KeySource> {
    let id = provider_id(id)?;
    if state.store().get(id, Mode::ApiKey).ok().flatten().is_some() {
        return Some(KeySource::Stored);
    }
    let variable = match id {
        ProviderId::Anthropic => ANTHROPIC_KEY_VARIABLE,
        ProviderId::OpenAi => OPENAI_KEY_VARIABLE,
        ProviderId::Gemini => GEMINI_KEY_VARIABLE,
    };
    environment_key(variable).map(|_| KeySource::Environment)
}

pub fn list(state: &AppState) -> Vec<ProviderInfo> {
    let settings = state.settings();
    let mut providers = Vec::new();
    for (id, name) in BUILT_IN {
        let source = built_in_key_source(state, id);
        providers.push(ProviderInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            group: provider_group(id).to_owned(),
            protocol: "built_in".to_owned(),
            base_url: String::new(),
            enabled: true,
            has_key: source.is_some(),
            key_source: source,
            kind: "builtin".to_owned(),
        });
    }
    for spec in presets::ready() {
        let custom = settings
            .custom_providers
            .iter()
            .any(|own| own.id == spec.id);
        if custom {
            continue;
        }
        providers.push(describe(&settings, &spec, state, custom));
    }
    for spec in &settings.custom_providers {
        providers.push(describe(&settings, spec, state, true));
    }
    providers
}

fn describe(
    settings: &Settings,
    spec: &ProviderSpec,
    state: &AppState,
    custom: bool,
) -> ProviderInfo {
    let source = key_source(state, spec);
    ProviderInfo {
        id: spec.id.clone(),
        name: spec.name.clone(),
        group: group_name(spec.group).to_owned(),
        protocol: protocol_name(spec).to_owned(),
        base_url: spec.base_url.clone(),
        enabled: is_listed(settings, &spec.id, source),
        has_key: source.is_some(),
        key_source: source,
        kind: if custom { "custom" } else { "preset" }.to_owned(),
    }
}

#[tauri::command]
pub fn providers_list(state: State<'_, AppState>) -> Vec<ProviderInfo> {
    list(state.inner())
}

#[tauri::command]
pub fn custom_provider_save(
    state: State<'_, AppState>,
    spec: ProviderSpec,
) -> Result<Vec<ProviderInfo>, ErrorEnvelope> {
    let mut settings = state.settings();
    let spec = prepare(spec, &settings)?;
    settings.custom_providers.retain(|own| own.id != spec.id);
    settings.custom_providers.push(spec.clone());
    if !settings.enabled_providers.contains(&spec.id) {
        settings.enabled_providers.push(spec.id.clone());
    }
    settings
        .disabled_providers
        .retain(|entry| *entry != spec.id);
    state.replace_settings(settings)?;
    crate::catalog::invalidate(&spec.id);
    tracing::info!(provider = %spec.id, "custom provider saved");
    Ok(list(state.inner()))
}

fn prepare(mut spec: ProviderSpec, settings: &Settings) -> Result<ProviderSpec, ErrorEnvelope> {
    spec.id = spec.id.trim().to_ascii_lowercase();
    spec.credential_key.clone_from(&spec.id);
    spec.name = spec.name.trim().to_owned();
    spec.base_url = spec.base_url.trim().to_owned();
    if spec.name.is_empty() {
        return Err(settings_error("Give the provider a name."));
    }
    if BUILT_IN.iter().any(|(id, _)| *id == spec.id) {
        return Err(settings_error(
            "That id belongs to a built-in provider. Choose another one.",
        ));
    }
    if presets::find(&spec.id).is_some()
        && !settings
            .custom_providers
            .iter()
            .any(|own| own.id == spec.id)
    {
        return Err(settings_error(
            "That id belongs to a ready-made provider. Choose another one.",
        ));
    }
    spec.validate()
        .map_err(|error| settings_error(error.to_string()))?;
    Ok(spec)
}

#[tauri::command]
pub fn custom_provider_delete(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<ProviderInfo>, ErrorEnvelope> {
    let mut settings = state.settings();
    let Some(spec) = settings
        .custom_providers
        .iter()
        .find(|own| own.id == id)
        .cloned()
    else {
        return Err(settings_error("That provider is not a custom one."));
    };
    settings.custom_providers.retain(|own| own.id != id);
    settings.enabled_providers.retain(|enabled| *enabled != id);
    settings
        .disabled_providers
        .retain(|disabled| *disabled != id);
    if settings.provider == id {
        settings.provider = bh_config::Settings::default().provider;
    }
    state.replace_settings(settings)?;
    if let Err(error) = state.store().delete_compat(&spec.credential_key) {
        tracing::warn!(provider = %id, "the stored key could not be erased");
        return Err(envelope(error.kind, error.message));
    }
    crate::catalog::invalidate(&id);
    tracing::info!(provider = %id, "custom provider deleted");
    Ok(list(state.inner()))
}

#[tauri::command]
pub fn provider_enable(
    state: State<'_, AppState>,
    id: String,
    enabled: bool,
) -> Result<Vec<ProviderInfo>, ErrorEnvelope> {
    let mut settings = state.settings();
    if provider_id(&id).is_some() || id == ANTIGRAVITY {
        return Err(settings_error("Built-in providers are always enabled."));
    }
    if spec_for(&settings, &id).is_none() {
        return Err(settings_error("That provider is not defined."));
    }
    settings.enabled_providers.retain(|entry| *entry != id);
    settings.disabled_providers.retain(|entry| *entry != id);
    if enabled {
        settings.enabled_providers.push(id);
    } else {
        settings.disabled_providers.push(id);
    }
    state.replace_settings(settings)?;
    Ok(list(state.inner()))
}

#[cfg(test)]
mod tests {
    use bh_config::Settings;
    use bh_types::{AuthStyle, ModelSource, Protocol, ProviderGroup, ProviderSpec, ReasoningStyle};

    use bh_compat::KeyState;

    use super::{
        KeySource, built_in_name, is_listed, prepare, provider_group, provider_id, source_of,
        spec_for,
    };

    #[test]
    fn an_environment_key_is_a_source_but_never_switches_a_provider_on() {
        assert_eq!(
            source_of(&KeyState::Missing, true),
            Some(KeySource::Environment)
        );
        assert_eq!(source_of(&KeyState::Missing, false), None);
        assert_eq!(source_of(&KeyState::WrongOrigin, true), None);
        assert_eq!(
            source_of(&KeyState::Usable("sk-1".to_owned()), true),
            Some(KeySource::Stored)
        );
        assert_eq!(
            source_of(&KeyState::NotNeeded, false),
            Some(KeySource::NotNeeded)
        );
        let settings = Settings::default();
        assert!(!is_listed(
            &settings,
            "opencode",
            Some(KeySource::Environment)
        ));
        assert!(!is_listed(
            &settings,
            "opencode-go",
            Some(KeySource::Environment)
        ));
        assert!(!is_listed(&settings, "opencode-go", None));
    }

    #[test]
    fn only_the_switched_on_or_keyed_provider_is_listed() {
        let settings = Settings {
            enabled_providers: vec!["opencode-go".to_owned()],
            ..Settings::default()
        };
        assert!(is_listed(
            &settings,
            "opencode-go",
            Some(KeySource::Environment)
        ));
        assert!(!is_listed(
            &settings,
            "opencode",
            Some(KeySource::Environment)
        ));
        assert!(is_listed(&settings, "opencode", Some(KeySource::Stored)));
        let switched_off = Settings {
            disabled_providers: vec!["opencode".to_owned()],
            provider: "opencode".to_owned(),
            ..Settings::default()
        };
        assert!(!is_listed(
            &switched_off,
            "opencode",
            Some(KeySource::Stored)
        ));
        let chosen = Settings {
            provider: "opencode-go".to_owned(),
            ..Settings::default()
        };
        assert!(is_listed(
            &chosen,
            "opencode-go",
            Some(KeySource::Environment)
        ));
        assert!(!is_listed(
            &chosen,
            "opencode",
            Some(KeySource::Environment)
        ));
    }

    #[test]
    fn built_in_providers_have_display_names() {
        assert_eq!(built_in_name("anthropic"), Some("Anthropic"));
        assert_eq!(built_in_name("openai"), Some("OpenAI"));
        assert_eq!(built_in_name("gemini"), Some("Google"));
        assert_eq!(built_in_name("antigravity"), Some("Antigravity"));
        assert_eq!(built_in_name("opencode-go"), None);
    }

    fn custom_base() -> ProviderSpec {
        ProviderSpec {
            id: "own".to_owned(),
            name: "Own".to_owned(),
            group: ProviderGroup::Custom,
            base_url: "https://api.own.example/v1".to_owned(),
            protocol: Protocol::OpenAiChat,
            auth: AuthStyle::Bearer,
            extra_headers: Vec::new(),
            models: ModelSource::Static,
            fallback_models: Vec::new(),
            models_dev_key: None,
            reasoning: ReasoningStyle::None,
            reasoning_delta_fields: Vec::new(),
            credential_key: "own".to_owned(),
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

    #[test]
    fn choosing_a_model_keeps_its_provider_switched_on() {
        let mut settings = Settings {
            provider: "opencode-go".to_owned(),
            ..Settings::default()
        };
        super::adopt(&mut settings);
        assert!(
            settings
                .enabled_providers
                .contains(&"opencode-go".to_owned())
        );
        assert!(
            !settings
                .disabled_providers
                .contains(&"opencode-go".to_owned())
        );
        let mut stale = Settings {
            provider: "opencode-gone".to_owned(),
            ..Settings::default()
        };
        super::adopt(&mut stale);
        assert_eq!(stale.enabled_providers, Vec::<String>::new());
    }

    #[test]
    fn built_in_ids_map_to_kinds_and_compat_ids_do_not() {
        assert_eq!(
            provider_id("anthropic"),
            Some(bh_auth::ProviderId::Anthropic)
        );
        assert_eq!(provider_id("openai"), Some(bh_auth::ProviderId::OpenAi));
        assert_eq!(provider_id("gemini"), Some(bh_auth::ProviderId::Gemini));
        assert_eq!(provider_id("openrouter"), None);
        assert_eq!(provider_group("antigravity"), "local");
        assert_eq!(provider_group("own"), "custom");
    }

    #[test]
    fn a_saved_provider_keeps_its_own_key_and_cannot_take_a_built_in_id() {
        let mut own = custom_base();
        own.id = " Own-Provider ".to_owned();
        own.credential_key = "openrouter".to_owned();
        let prepared = prepare(own, &Settings::default()).expect("a valid provider is accepted");
        assert_eq!(prepared.id, "own-provider");
        assert_eq!(prepared.credential_key, "own-provider");
        let mut stolen = custom_base();
        stolen.id = "openai".to_owned();
        assert!(prepare(stolen, &Settings::default()).is_err());
        let mut preset = custom_base();
        preset.id = "openrouter".to_owned();
        assert!(prepare(preset, &Settings::default()).is_err());
    }

    #[test]
    fn a_spec_is_found_in_the_settings_before_the_ready_table() {
        let mut settings = Settings::default();
        assert!(spec_for(&settings, "openrouter").is_some());
        assert!(spec_for(&settings, "missing").is_none());
        let mut own = custom_base();
        own.base_url = "https://api.own.example/v1".to_owned();
        settings.custom_providers.push(own);
        assert_eq!(
            spec_for(&settings, "own").map(|spec| spec.base_url),
            Some("https://api.own.example/v1".to_owned())
        );
    }
}
