#![allow(clippy::needless_pass_by_value)]

use std::sync::Arc;

use bh_anthropic::{AnthropicConfig, AnthropicProvider};
use bh_antigravity::{AntigravityConfig, AntigravityProvider};
use bh_auth::{
    AuthError, AuthErrorKind, CompatCredential, Credential, CredentialStore, Mode, ProviderId,
    Refresher, TokenVault, Tokens,
};
use bh_claude_cli::ClaudeCliProvider;
use bh_codex_cli::CodexCliProvider;
use bh_compat::{KeyState, canonical_origin, key_for, presets};
use bh_config::Settings;
use bh_gemini::{GeminiConfig, GeminiProvider};
use bh_openai::{OpenAiConfig, OpenAiProvider};
use bh_provider::{ApiKey, Provider};
use bh_types::{
    ErrorCode, ModelSource, ProviderGroup, ProviderSpec, UserAction, ipc::ErrorEnvelope,
};
use serde::Serialize;
use tauri::State;

use crate::commands::AppState;

pub const ANTHROPIC_KEY_VARIABLE: &str = "ANTHROPIC_API_KEY";
pub const OPENAI_KEY_VARIABLE: &str = "OPENAI_API_KEY";
pub const GEMINI_KEY_VARIABLE: &str = "GEMINI_API_KEY";
pub const ANTIGRAVITY: &str = "antigravity";
pub const CLAUDE_CODE: &str = "claude_code";
pub const CODEX: &str = "codex";

const BUILT_IN: [(&str, &str); 6] = [
    (CLAUDE_CODE, "Claude"),
    (CODEX, "ChatGPT"),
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
    pub key_source: Option<KeySource>,
    pub kind: String,
    pub notes_url: Option<String>,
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

pub fn preserve_key_origin(spec: &mut ProviderSpec, store: &CredentialStore) {
    if spec.credential_key == "openkodo"
        && matches!(spec.id.as_str(), "openkodo" | "openkodo-anthropic")
        && let Ok(Some(saved)) = store.get_compat(&spec.credential_key)
        && saved.origin.as_deref() == Some("https://api.openkodo.dev")
        && canonical_origin(&spec.base_url).as_deref() == Some("https://api.openkodo.ai")
    {
        spec.base_url =
            spec.base_url
                .replacen("https://api.openkodo.ai", "https://api.openkodo.dev", 1);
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
    if id == ANTIGRAVITY
        || id == CLAUDE_CODE
        || id == CODEX
        || provider_id(&id).is_some()
        || spec_for(settings, &id).is_some()
    {
        if !settings.enabled_providers.contains(&id) {
            settings.enabled_providers.push(id.clone());
        }
        settings.disabled_providers.retain(|entry| *entry != id);
    }
}

pub fn provider_group(id: &str) -> &'static str {
    match id {
        CLAUDE_CODE | CODEX | "anthropic" | "openai" | "gemini" => "lab",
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

pub fn built_in_key(id: ProviderId) -> &'static str {
    match id {
        ProviderId::Anthropic => "anthropic",
        ProviderId::OpenAi => "openai",
        ProviderId::Gemini => "gemini",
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

pub enum Access {
    OAuth(Tokens),
    ApiKey(String),
}

pub struct Granted {
    pub access: Access,
    pub sign_in_revoked: bool,
}

pub struct Resolved {
    pub provider: Arc<dyn Provider>,
    pub signed_in: Option<(ProviderId, Tokens)>,
    pub images: Option<crate::images::Api>,
}

impl Resolved {
    pub fn price(
        &self,
        catalog: &crate::catalog::Catalog,
        settings: &Settings,
    ) -> Option<bh_types::Price> {
        catalog
            .price(&settings.provider, &settings.model)
            .filter(|_| self.signed_in.is_none())
    }
}

pub async fn resolve(
    state: &AppState,
    settings: &Settings,
    conversation: &str,
) -> Result<Resolved, ErrorEnvelope> {
    if settings.provider == ANTIGRAVITY {
        return Ok(Resolved {
            provider: antigravity().await?,
            signed_in: None,
            images: None,
        });
    }
    if settings.provider == CLAUDE_CODE {
        return Ok(Resolved {
            provider: claude_code()?,
            signed_in: None,
            images: None,
        });
    }
    if settings.provider == CODEX {
        return Ok(Resolved {
            provider: codex()?,
            signed_in: None,
            images: None,
        });
    }
    let Some(id) = provider_id(&settings.provider) else {
        return Ok(Resolved {
            provider: compatible(settings, state, &settings.provider, conversation).await?,
            signed_in: None,
            images: compatible_image_api(settings, state.store(), &settings.provider),
        });
    };
    let api_key = provider_api_key(state, settings, id).await?;
    let granted = access(state.refresher(), state.store(), id, api_key)
        .await
        .map_err(auth_envelope)?
        .ok_or_else(|| missing(id))?;
    let provider = build(id, &granted.access)?;
    let images = image_api(id, &granted.access);
    let signed_in = match granted.access {
        Access::OAuth(tokens) => Some((id, tokens)),
        Access::ApiKey(_) => None,
    };
    Ok(Resolved {
        provider,
        signed_in,
        images,
    })
}

fn image_api(id: ProviderId, access: &Access) -> Option<crate::images::Api> {
    let Access::ApiKey(key) = access else {
        return None;
    };
    match id {
        ProviderId::OpenAi => Some(crate::images::Api {
            kind: crate::images::Kind::OpenAi,
            base_url: "https://api.openai.com/v1".to_owned(),
            key: Some(key.clone()),
        }),
        ProviderId::Gemini => Some(crate::images::Api {
            kind: crate::images::Kind::Gemini,
            base_url: "https://generativelanguage.googleapis.com/v1beta".to_owned(),
            key: Some(key.clone()),
        }),
        ProviderId::Anthropic => None,
    }
}

fn compatible_image_api(
    settings: &Settings,
    store: &CredentialStore,
    id: &str,
) -> Option<crate::images::Api> {
    let mut spec = spec_for(settings, id)?;
    preserve_key_origin(&mut spec, store);
    let stored = store.get_compat(&spec.credential_key).ok()?;
    let key = provider_key(&spec, stored.as_ref()).ok()?;
    Some(crate::images::Api {
        kind: crate::images::Kind::OpenAi,
        base_url: spec.base_url.clone(),
        key,
    })
}

pub async fn renewed(
    state: &AppState,
    id: ProviderId,
    rejected: &Tokens,
) -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    let tokens = state
        .refresher()
        .renew(state.store(), id, rejected)
        .await
        .map_err(auth_envelope)?;
    build(id, &Access::OAuth(tokens))
}

pub async fn access(
    refresher: &Refresher,
    vault: &dyn TokenVault,
    id: ProviderId,
    api_key: Option<String>,
) -> Result<Option<Granted>, AuthError> {
    let granted = |access, sign_in_revoked| Granted {
        access,
        sign_in_revoked,
    };
    match refresher.tokens(vault, id).await {
        Ok(Some(tokens)) => Ok(Some(granted(Access::OAuth(tokens), false))),
        Ok(None) => Ok(api_key.map(|key| granted(Access::ApiKey(key), false))),
        Err(error)
            if matches!(
                error.kind,
                AuthErrorKind::Configuration | AuthErrorKind::Revoked
            ) =>
        {
            match api_key {
                Some(key) => {
                    tracing::info!(
                        provider = built_in_key(id),
                        "the stored sign-in cannot be refreshed, using the API key instead"
                    );
                    Ok(Some(granted(
                        Access::ApiKey(key),
                        error.kind == AuthErrorKind::Revoked,
                    )))
                }
                None => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

pub fn stored_api_key(
    store: &CredentialStore,
    id: ProviderId,
) -> Result<Option<String>, AuthError> {
    Ok(match store.get(id, Mode::ApiKey)? {
        Some(Credential::ApiKey(key)) => Some(key),
        Some(Credential::OAuth(_)) | None => environment_api_key(id),
    })
}

async fn provider_api_key(
    state: &AppState,
    settings: &Settings,
    id: ProviderId,
) -> Result<Option<String>, ErrorEnvelope> {
    if settings.enterprise.sso_required {
        return crate::sso::access_token(&settings.enterprise.sso_issuer)
            .await
            .map(Some);
    }
    stored_api_key(state.store(), id).map_err(auth_envelope)
}

pub fn environment_api_key(id: ProviderId) -> Option<String> {
    environment_key(key_variable(id))
}

fn key_variable(id: ProviderId) -> &'static str {
    match id {
        ProviderId::Anthropic => ANTHROPIC_KEY_VARIABLE,
        ProviderId::OpenAi => OPENAI_KEY_VARIABLE,
        ProviderId::Gemini => GEMINI_KEY_VARIABLE,
    }
}

fn build(id: ProviderId, access: &Access) -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    match (id, access) {
        (ProviderId::Anthropic | ProviderId::OpenAi, Access::OAuth(_)) => Err(missing(id)),
        (ProviderId::Anthropic, Access::ApiKey(key)) => boxed(AnthropicProvider::new(
            &ApiKey::new(key.clone()).map_err(provider_envelope)?,
            &AnthropicConfig::default(),
        )),
        (ProviderId::OpenAi, Access::ApiKey(key)) => {
            boxed(OpenAiProvider::new(&OpenAiConfig::api_key(key)))
        }
        (ProviderId::Gemini, Access::OAuth(tokens)) => {
            boxed(GeminiProvider::new(&GeminiConfig::google(&tokens.access)))
        }
        (ProviderId::Gemini, Access::ApiKey(key)) => {
            boxed(GeminiProvider::new(&GeminiConfig::api_key(key)))
        }
    }
}

fn boxed<P: Provider + 'static>(
    provider: Result<P, bh_provider::ProviderError>,
) -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    provider
        .map(|provider| Arc::new(provider) as Arc<dyn Provider>)
        .map_err(provider_envelope)
}

async fn compatible(
    settings: &Settings,
    state: &AppState,
    id: &str,
    conversation: &str,
) -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    let Some(mut spec) = spec_for(settings, id) else {
        return Err(not_configured(id));
    };
    preserve_key_origin(&mut spec, state.store());
    let key = if settings.enterprise.sso_required {
        Some(crate::sso::access_token(&settings.enterprise.sso_issuer).await?)
    } else {
        let stored = state
            .store()
            .get_compat(&spec.credential_key)
            .map_err(auth_envelope)?;
        provider_key(&spec, stored.as_ref())?
    };
    let (mut api, mut tools) = state
        .catalog()
        .model_protocol(id, &settings.model)
        .unwrap_or_default();
    let mut efforts = state.catalog().supported_efforts(id, &settings.model, &[]);
    if (!spec.routes.is_empty() && api.is_none())
        || (efforts.is_empty()
            && matches!(
                id,
                "vercel"
                    | "openrouter"
                    | "deepseek"
                    | "groq"
                    | "xai"
                    | "mistral"
                    | "together"
                    | "openkodo-anthropic"
            ))
    {
        let models = bh_compat::list_models(&spec, key.as_deref())
            .await
            .map_err(provider_envelope)?;
        if let Some(model) = models.into_iter().find(|model| model.id == settings.model) {
            api = Some(model.api.unwrap_or_else(|| "chat-completions".to_owned()));
            tools = model.tools;
            efforts = model
                .efforts
                .iter()
                .filter_map(|name| bh_types::Effort::from_name(name))
                .collect();
        }
    }
    bh_compat::build_for_model(
        &spec,
        key.as_deref(),
        Some(conversation),
        settings.cache.compatible,
        api.as_deref(),
        tools,
        &efforts,
    )
    .map_err(provider_envelope)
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

pub fn environment_key(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty())
}

fn claude_code() -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    let Some(program) = bh_claude_cli::locate() else {
        return Err(ErrorEnvelope {
            code: ErrorCode::AuthMissing,
            message: "Claude Code is not installed. Install it from Settings, then sign in."
                .to_owned(),
            retryable: false,
            user_action: Some(UserAction::OpenSettings),
            request_id: None,
            correlation_id: "auth".to_owned(),
        });
    };
    Ok(Arc::new(ClaudeCliProvider::new(program)))
}

fn codex() -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    let Some(program) = bh_codex_cli::locate() else {
        return Err(ErrorEnvelope {
            code: ErrorCode::AuthMissing,
            message: "Codex is not installed. Install it from Settings, then sign in.".to_owned(),
            retryable: false,
            user_action: Some(UserAction::OpenSettings),
            request_id: None,
            correlation_id: "auth".to_owned(),
        });
    };
    Ok(Arc::new(CodexCliProvider::new(program)))
}

async fn antigravity() -> Result<Arc<dyn Provider>, ErrorEnvelope> {
    boxed(AntigravityProvider::connect(&AntigravityConfig::default()).await)
}

fn missing(provider: ProviderId) -> ErrorEnvelope {
    let variable = key_variable(provider);
    let name = built_in_name(built_in_key(provider)).unwrap_or("provider");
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

pub fn auth_envelope(error: AuthError) -> ErrorEnvelope {
    let (code, retryable, user_action) = match error.kind {
        AuthErrorKind::Store => (ErrorCode::Internal, false, None),
        AuthErrorKind::Network | AuthErrorKind::Timeout => {
            (ErrorCode::NetworkUnreachable, true, Some(UserAction::Retry))
        }
        AuthErrorKind::Revoked => (
            ErrorCode::AuthInvalid,
            false,
            Some(UserAction::OpenSettings),
        ),
        AuthErrorKind::Provider | AuthErrorKind::StateMismatch => {
            (ErrorCode::AuthInvalid, false, Some(UserAction::AddApiKey))
        }
        AuthErrorKind::Configuration => {
            (ErrorCode::AuthMissing, false, Some(UserAction::AddApiKey))
        }
    };
    ErrorEnvelope {
        code,
        message: error.message,
        retryable,
        user_action,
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
    environment_api_key(id).map(|_| KeySource::Environment)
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
            key_source: source,
            kind: "builtin".to_owned(),
            notes_url: None,
        });
    }
    for mut spec in presets::ready() {
        preserve_key_origin(&mut spec, state.store());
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
        key_source: source,
        kind: if custom { "custom" } else { "preset" }.to_owned(),
        notes_url: spec.notes_url.clone(),
    }
}

#[tauri::command(async)]
pub fn providers_list(state: State<'_, AppState>) -> Vec<ProviderInfo> {
    list(state.inner())
}

#[tauri::command(async)]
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
    state.catalog().invalidate(&spec.id);
    tracing::info!(provider = %spec.id, "custom provider saved");
    Ok(list(state.inner()))
}

pub(crate) fn prepare(
    mut spec: ProviderSpec,
    settings: &Settings,
) -> Result<ProviderSpec, ErrorEnvelope> {
    spec.id = spec.id.trim().to_ascii_lowercase();
    spec.credential_key.clone_from(&spec.id);
    spec.name = spec.name.trim().to_owned();
    spec.base_url = spec.base_url.trim().to_owned();
    if matches!(spec.models, ModelSource::Live { .. }) {
        spec.static_models.clear();
    }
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

#[tauri::command(async)]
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
        return Err(auth_envelope(error));
    }
    state.catalog().invalidate(&id);
    tracing::info!(provider = %id, "custom provider deleted");
    Ok(list(state.inner()))
}

#[tauri::command(async)]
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
        KeySource, ProviderInfo, built_in_name, is_listed, prepare, provider_group, provider_id,
        source_of, spec_for,
    };

    #[test]
    fn the_provider_wire_shape_names_the_key_source_only() {
        let wire = serde_json::to_value(ProviderInfo {
            id: "openrouter".to_owned(),
            name: "OpenRouter".to_owned(),
            group: "gateway".to_owned(),
            protocol: "openai_chat".to_owned(),
            base_url: "https://openrouter.ai/api/v1".to_owned(),
            enabled: true,
            key_source: Some(KeySource::Environment),
            kind: "preset".to_owned(),
            notes_url: Some("https://openrouter.ai/docs".to_owned()),
        })
        .expect("a provider serializes");
        assert_eq!(wire["keySource"], "environment");
        assert_eq!(wire["enabled"], true);
        assert!(wire.get("hasKey").is_none());
        assert_eq!(wire["notesUrl"], "https://openrouter.ai/docs");
    }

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
            static_models: Vec::new(),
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
    fn typed_model_ids_are_kept_only_for_a_provider_without_a_list_path() {
        let typed = vec!["own-model".to_owned()];
        let mut fixed = custom_base();
        fixed.static_models.clone_from(&typed);
        let prepared = prepare(fixed, &Settings::default()).expect("a static provider is accepted");
        assert_eq!(prepared.static_models, typed);
        let mut listed = custom_base();
        listed.static_models = typed;
        listed.models = ModelSource::Live {
            path: "/models".to_owned(),
            list_key: "data".to_owned(),
            id_key: "id".to_owned(),
            label_key: None,
        };
        let prepared =
            prepare(listed, &Settings::default()).expect("a listed provider is accepted");
        assert_eq!(prepared.static_models, Vec::<String>::new());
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
