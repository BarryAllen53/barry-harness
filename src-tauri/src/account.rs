#![allow(clippy::needless_pass_by_value)]

use bh_auth::{Credential, CredentialStore, Mode, Pending, ProviderId, SIGN_IN_TIMEOUT, Tokens};
use bh_compat::canonical_origin;
use bh_config::Settings;
use bh_types::{ErrorCode, ProviderSpec, ipc::ErrorEnvelope};
use serde::Serialize;
use tauri::State;

use crate::{
    commands::AppState,
    providers::{self, auth_envelope, built_in_key},
};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInStatus {
    pub provider: String,
    pub signed_in: bool,
    pub account_label: Option<String>,
    pub expires_at: Option<u64>,
    pub has_api_key: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SignInOutcome {
    SignedIn {
        account_label: Option<String>,
        expires_at: u64,
    },
}

fn parse_provider(name: &str) -> Result<ProviderId, ErrorEnvelope> {
    providers::provider_id(name).ok_or_else(|| parse_provider_error(name))
}

fn status(store: &CredentialStore, provider: ProviderId) -> Result<SignInStatus, ErrorEnvelope> {
    let state = store.state(provider, Mode::OAuth).map_err(auth_envelope)?;
    Ok(SignInStatus {
        provider: built_in_key(provider).to_owned(),
        signed_in: state.is_some(),
        account_label: state.as_ref().and_then(|state| state.account_label.clone()),
        expires_at: state.map(|state| state.expires_at),
        has_api_key: store
            .get(provider, Mode::ApiKey)
            .map_err(auth_envelope)?
            .is_some(),
    })
}

async fn store_tokens(
    state: &AppState,
    provider: ProviderId,
    tokens: Tokens,
) -> Result<SignInOutcome, ErrorEnvelope> {
    let account_label = tokens.account_label.clone();
    let expires_at = tokens.expires_at;
    state
        .refresher()
        .replace(state.store(), provider, Some(&tokens))
        .await
        .map_err(auth_envelope)?;
    state.catalog().invalidate(built_in_key(provider));
    tracing::info!(provider = built_in_key(provider), "oauth credential stored");
    Ok(SignInOutcome::SignedIn {
        account_label,
        expires_at,
    })
}

#[tauri::command(async)]
pub fn settings_get(state: State<'_, AppState>) -> Result<Settings, ErrorEnvelope> {
    state.readable_settings().map(public_settings)
}

#[tauri::command(async)]
pub fn settings_revision(state: State<'_, AppState>) -> u64 {
    state.settings_revision()
}

#[tauri::command(async)]
pub fn settings_set(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    settings: Settings,
    base: Option<u64>,
) -> Result<Settings, ErrorEnvelope> {
    save_settings(&app, &state, settings, base).map(public_settings)
}

pub(crate) fn save_settings(
    app: &tauri::AppHandle,
    state: &AppState,
    mut settings: Settings,
    base: Option<u64>,
) -> Result<Settings, ErrorEnvelope> {
    providers::adopt(&mut settings);
    let before = state.settings();
    if settings.remote.password_hash.is_empty() {
        settings
            .remote
            .password_hash
            .clone_from(&before.remote.password_hash);
    }
    if settings.remote.enabled && !settings.remote.password_set() {
        settings.remote.enabled = false;
    }
    match base {
        Some(base) => state.replace_settings_at(base, settings)?,
        None => state.replace_settings(settings)?,
    }
    let saved = state.settings();
    crate::apply_tool_settings(&saved);
    if before.automations_background != saved.automations_background {
        let install = saved.automations_background;
        std::thread::spawn(move || match crate::automations::set_logon_task(install) {
            Ok(message) => tracing::info!(%message, "automation sign-in task changed"),
            Err(error) => {
                tracing::warn!(%error, "the automation sign-in task could not be changed");
            }
        });
    }
    let keys = changed_settings_keys(&before, &saved);
    if !keys.is_empty() {
        crate::audit::record("settings_saved", serde_json::json!({ "keys": keys }));
    }
    if before.remote != saved.remote {
        crate::remote::apply(app);
    }
    Ok(saved)
}

fn public_settings(mut settings: Settings) -> Settings {
    settings.remote.password_hash.clear();
    settings
}

fn changed_settings_keys(before: &Settings, after: &Settings) -> Vec<String> {
    let (Ok(before), Ok(after)) = (serde_json::to_value(before), serde_json::to_value(after))
    else {
        return Vec::new();
    };
    let (Some(before), Some(after)) = (before.as_object(), after.as_object()) else {
        return Vec::new();
    };
    let mut keys: Vec<String> = before
        .keys()
        .chain(after.keys())
        .filter(|key| before.get(*key) != after.get(*key))
        .cloned()
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

#[tauri::command(async)]
pub fn credential_state(state: State<'_, AppState>) -> Result<Vec<SignInStatus>, ErrorEnvelope> {
    [
        ProviderId::Anthropic,
        ProviderId::OpenAi,
        ProviderId::Gemini,
    ]
    .into_iter()
    .map(|provider| status(state.store(), provider))
    .collect()
}

#[tauri::command(async)]
pub fn credential_set(
    state: State<'_, AppState>,
    provider: String,
    api_key: String,
) -> Result<SignInStatus, ErrorEnvelope> {
    if state.settings().enterprise.sso_required {
        return Err(ErrorEnvelope {
            code: ErrorCode::InvalidRequest,
            message: "API keys are turned off while single sign-on is required. Sign in with your organization account, or turn the requirement off in Settings."
                .to_owned(),
            retryable: false,
            user_action: None,
            request_id: None,
            correlation_id: "settings".to_owned(),
        });
    }
    let trimmed = api_key.trim().to_owned();
    if trimmed.is_empty() {
        return Err(ErrorEnvelope {
            code: ErrorCode::InvalidRequest,
            message: "Paste an API key first.".to_owned(),
            retryable: false,
            user_action: None,
            request_id: None,
            correlation_id: "settings".to_owned(),
        });
    }
    if let Ok(id) = parse_provider(&provider) {
        state
            .store()
            .set(id, Mode::ApiKey, &Credential::ApiKey(trimmed))
            .map_err(auth_envelope)?;
        state.catalog().invalidate(built_in_key(id));
        crate::audit::record(
            "credential_saved",
            serde_json::json!({ "provider": built_in_key(id) }),
        );
        return status(state.store(), id);
    }
    let mut settings = state.settings();
    let Some(spec) = providers::spec_for(&settings, &provider) else {
        return Err(parse_provider_error(&provider));
    };
    let origin = canonical_origin(&spec.base_url).ok_or_else(|| ErrorEnvelope {
        code: ErrorCode::InvalidRequest,
        message: format!("{} does not have a usable base URL.", spec.name),
        retryable: false,
        user_action: None,
        request_id: None,
        correlation_id: "settings".to_owned(),
    })?;
    state
        .store()
        .set_compat(&spec.credential_key, &trimmed, Some(&origin))
        .map_err(auth_envelope)?;
    state.catalog().invalidate(&spec.id);
    if !settings.enabled_providers.contains(&spec.id) {
        settings.enabled_providers.push(spec.id.clone());
        state.replace_settings(settings)?;
    }
    tracing::info!(provider = %spec.id, "api key stored for a compatible provider");
    crate::audit::record(
        "credential_saved",
        serde_json::json!({ "provider": spec.id }),
    );
    Ok(compatible_status(&spec, true))
}

fn parse_provider_error(name: &str) -> ErrorEnvelope {
    ErrorEnvelope {
        code: ErrorCode::InvalidRequest,
        message: format!("Unknown provider {name}."),
        retryable: false,
        user_action: None,
        request_id: None,
        correlation_id: "settings".to_owned(),
    }
}

fn compatible_status(spec: &ProviderSpec, has_api_key: bool) -> SignInStatus {
    SignInStatus {
        provider: spec.id.clone(),
        signed_in: false,
        account_label: None,
        expires_at: None,
        has_api_key,
    }
}

#[tauri::command(async)]
pub fn credential_delete(
    state: State<'_, AppState>,
    provider: String,
) -> Result<SignInStatus, ErrorEnvelope> {
    if let Ok(id) = parse_provider(&provider) {
        state
            .store()
            .delete(id, Mode::ApiKey)
            .map_err(auth_envelope)?;
        state.catalog().invalidate(built_in_key(id));
        crate::audit::record(
            "credential_saved",
            serde_json::json!({ "provider": built_in_key(id) }),
        );
        return status(state.store(), id);
    }
    let settings = state.settings();
    let Some(spec) = providers::spec_for(&settings, &provider) else {
        return Err(parse_provider_error(&provider));
    };
    state
        .store()
        .delete_compat(&spec.credential_key)
        .map_err(auth_envelope)?;
    state.catalog().invalidate(&spec.id);
    crate::audit::record(
        "credential_removed",
        serde_json::json!({ "provider": spec.id }),
    );
    Ok(compatible_status(&spec, false))
}

#[tauri::command]
pub async fn sign_in(
    state: State<'_, AppState>,
    provider: String,
) -> Result<SignInOutcome, ErrorEnvelope> {
    let provider = parse_provider(&provider)?;
    let pending = Pending::start(provider).await.map_err(auth_envelope)?;
    let url = pending.url().to_owned();
    tracing::info!(
        host = url.split('?').next().unwrap_or_default(),
        len = url.len(),
        "sign-in page generated"
    );
    if let Err(error) = open_browser(&url) {
        tracing::warn!(%error, "the browser could not be opened");
    }
    let outcome = pending.wait(SIGN_IN_TIMEOUT).await;
    tracing::info!(
        provider = built_in_key(provider),
        ok = outcome.is_ok(),
        error = outcome.as_ref().err().map(|error| error.message.as_str()),
        "sign-in finished"
    );
    let tokens = outcome.map_err(auth_envelope)?;
    let signed_in = store_tokens(state.inner(), provider, tokens).await;
    if signed_in.is_ok() {
        crate::audit::record(
            "sign_in",
            serde_json::json!({ "provider": built_in_key(provider) }),
        );
    }
    signed_in
}

#[tauri::command]
pub async fn sign_out(
    state: State<'_, AppState>,
    provider: String,
) -> Result<SignInStatus, ErrorEnvelope> {
    let provider = parse_provider(&provider)?;
    state
        .refresher()
        .replace(state.store(), provider, None)
        .await
        .map_err(auth_envelope)?;
    state.catalog().invalidate(built_in_key(provider));
    status(state.store(), provider)
}

fn open_browser(url: &str) -> std::io::Result<()> {
    open::that_detached(url)
}
