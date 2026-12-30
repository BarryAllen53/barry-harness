#![allow(clippy::needless_pass_by_value)]

mod accounts;
mod compatible;
mod disk;
mod fetch;
mod public;
mod quota;
mod registry;
#[cfg(test)]
mod scratch;
#[cfg(test)]
mod test_server;

use std::time::Duration;

use bh_antigravity::{AntigravityConfig, AntigravityProvider, CatalogModel};
use bh_auth::{
    Credential, FingerprintSalt, Mode, ProviderId, account_fingerprint, compatible_fingerprint,
};
use bh_claude_cli::CliModel;
use bh_codex_cli::CodexModel;
use bh_compat::{KeyState, ListedModel, family_of, presets};
use bh_config::{ProjectEntry, Settings};
use bh_types::{
    Effort, ErrorCode, ProviderGroup, ProviderSpec, ReasoningStyle, UserAction, ipc::ErrorEnvelope,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{commands::AppState, errors, providers};

pub use registry::ProviderStatus;

use self::{
    accounts::{Accounts, Listed, Sources},
    disk::{DiskCache, StoredModel},
    public::PublicCatalog,
    registry::{Claim, Failure, Listing, Registry, Target},
};

pub const MODELS_CHANGED: &str = "models-changed";
const MODELS_DEV_URL: &str = "https://models.dev/api.json";
const FIRST_LIST_WAIT: Duration = Duration::from_secs(8);
const PROJECT_NAME_MAX: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub provider: String,
    pub provider_name: String,
    pub group: String,
    pub family: String,
    pub id: String,
    pub label: String,
    pub efforts: Vec<String>,
    pub context_window: Option<u32>,
    pub max_output: Option<u32>,
    pub free: bool,
    pub note: Option<String>,
    pub stale: bool,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    #[serde(skip)]
    pub price: Option<bh_types::Price>,
    #[serde(skip)]
    pub api: Option<String>,
}

pub struct Catalog {
    registry: Registry,
    accounts: Accounts,
    salt: FingerprintSalt,
}

impl Catalog {
    pub fn from_environment() -> Self {
        let directory = disk::app_data_directory();
        Self {
            registry: Registry::new(DiskCache::new(directory.join("catalog-cache.json"))),
            accounts: Accounts::new(Sources::default(), PublicCatalog::new(MODELS_DEV_URL)),
            salt: FingerprintSalt::load_or_create(&directory.join("catalog-salt.bin")),
        }
    }

    pub fn invalidate(&self, provider: &str) {
        self.registry.invalidate(provider);
    }

    pub fn output_limit(&self, provider: &str, model: &str) -> Option<u32> {
        self.registry.output_limit(provider, model)
    }

    pub fn context_limit(&self, provider: &str, model: &str) -> Option<u32> {
        self.registry.context_limit(provider, model)
    }

    pub fn price(&self, provider: &str, model: &str) -> Option<bh_types::Price> {
        self.registry.price(provider, model).or_else(|| {
            let dev_key = models_dev_key(provider)?;
            self.accounts.public_catalog().price(&dev_key, model)
        })
    }

    pub fn refresh_public(&self) {
        self.accounts.public_catalog().warm();
    }

    pub fn vision(&self, provider: &str, model: &str) -> Option<bool> {
        self.registry.vision(provider, model)
    }

    pub fn model_protocol(
        &self,
        provider: &str,
        model: &str,
    ) -> Option<(Option<String>, Option<bool>)> {
        self.registry.model_protocol(provider, model)
    }

    pub fn supported_efforts(
        &self,
        provider: &str,
        model: &str,
        fallback: &[Effort],
    ) -> Vec<Effort> {
        supported_efforts(self.registry.efforts(provider, model), fallback)
    }
}

fn supported_efforts(listed: Option<Vec<String>>, fallback: &[Effort]) -> Vec<Effort> {
    let listed: Vec<Effort> = listed
        .iter()
        .flatten()
        .filter_map(|name| Effort::from_name(name))
        .collect();
    if listed.is_empty() {
        fallback.to_vec()
    } else {
        listed
    }
}

fn built_in_name(provider: &str) -> String {
    providers::built_in_name(provider)
        .unwrap_or(provider)
        .to_owned()
}

fn note_for(provider: &str, free: bool) -> Option<String> {
    free.then(|| presets::free_model_note(provider))
        .flatten()
        .map(str::to_owned)
}

fn group_for(provider: &str) -> &'static str {
    match provider {
        providers::CLAUDE_CODE | providers::CODEX | "anthropic" | "openai" | "gemini" => "lab",
        providers::ANTIGRAVITY => "local",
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

fn efforts_for(provider: &str, model: &str) -> Vec<String> {
    let levels = match provider {
        "anthropic" => {
            let mut levels = bh_anthropic::capabilities_for(model).efforts;
            if !levels.contains(&Effort::None) {
                levels.insert(0, Effort::None);
            }
            Some(levels)
        }
        "gemini" => Some(bh_gemini::capabilities_for(model).efforts),
        "openai" => Some(bh_openai::reasoning_levels(model).to_vec()),
        _ => None,
    };
    if let Some(levels) = levels {
        return levels
            .into_iter()
            .map(|level| level.name().to_owned())
            .collect();
    }
    let scale: &[&str] = match provider {
        providers::ANTIGRAVITY => &["none"],
        providers::CLAUDE_CODE | providers::CODEX => &["low", "medium", "high", "xhigh", "max"],
        _ => &["none", "low", "medium", "high"],
    };
    scale.iter().map(|value| (*value).to_owned()).collect()
}

fn known_tools(provider: &str, id: &str) -> Option<bool> {
    let id = id.to_ascii_lowercase();
    match provider {
        "anthropic" => id.starts_with("claude").then_some(true),
        "openai" => (id.starts_with("gpt-4")
            || id.starts_with("gpt-5")
            || id.starts_with("gpt-3.5")
            || id.starts_with("chatgpt-4")
            || id.starts_with("o3")
            || id.starts_with("o4"))
        .then_some(true),
        "gemini" => id.starts_with("gemini").then_some(true),
        _ => None,
    }
}

fn known_vision(provider: &str, id: &str) -> Option<bool> {
    let id = id.to_ascii_lowercase();
    match provider {
        "anthropic" => id.starts_with("claude").then_some(true),
        "openai" => Some(
            id.starts_with("gpt-4")
                || id.starts_with("gpt-5")
                || id.starts_with("chatgpt-4")
                || id.starts_with("o3")
                || id.starts_with("o4")
                || id.contains("vision"),
        ),
        "gemini" => id.starts_with("gemini").then_some(true),
        _ => None,
    }
}

fn built_in_model(provider: &str, listed: Listed) -> ModelInfo {
    let tools = known_tools(provider, &listed.id);
    let vision = known_vision(provider, &listed.id);
    ModelInfo {
        provider: provider.to_owned(),
        provider_name: built_in_name(provider),
        group: group_for(provider).to_owned(),
        family: family_of(&listed.id).to_owned(),
        label: listed.label.unwrap_or_else(|| listed.id.clone()),
        efforts: listed
            .efforts
            .unwrap_or_else(|| efforts_for(provider, &listed.id)),
        id: listed.id,
        context_window: listed.context_window,
        max_output: listed.max_output,
        free: false,
        note: None,
        stale: false,
        tools,
        vision,
        price: None,
        api: None,
    }
}

fn restored_model(target: &Target, stored: StoredModel) -> ModelInfo {
    let provider = target.provider.as_str();
    let family = stored
        .family
        .unwrap_or_else(|| family_of(&stored.id).to_owned());
    ModelInfo {
        provider: provider.to_owned(),
        provider_name: target.name.clone(),
        group: stored
            .group
            .unwrap_or_else(|| group_for(provider).to_owned()),
        family,
        efforts: if stored.efforts.is_empty() {
            efforts_for(provider, &stored.id)
        } else {
            stored.efforts
        },
        id: stored.id,
        label: stored.label,
        context_window: stored.context_window,
        max_output: stored.max_output,
        free: stored.free,
        note: note_for(provider, stored.free),
        stale: false,
        tools: stored.tools,
        vision: stored.vision,
        price: stored.price,
        api: stored.api,
    }
}

async fn claude_code_listing() -> Result<Listing, Failure> {
    let Some(program) = bh_claude_cli::locate() else {
        return Err(Failure::Failed(
            "Claude Code is not installed on this computer.".to_owned(),
        ));
    };
    let status = bh_claude_cli::auth_status(&program)
        .await
        .map_err(|error| {
            tracing::debug!(%error, "the claude sign-in state is not available");
            Failure::Failed("Claude Code did not answer. Try again.".to_owned())
        })?;
    if !status.logged_in {
        return Err(Failure::NeedsLogin(
            "Sign in to Claude Code from Settings to list models.".to_owned(),
        ));
    }
    let models = bh_claude_cli::models(&program).await.map_err(|error| {
        tracing::debug!(%error, "claude models are not available");
        Failure::Failed("Claude Code could not list its models. Try again.".to_owned())
    })?;
    let models: Vec<ModelInfo> = models.iter().map(claude_code_model).collect();
    let notice = models
        .is_empty()
        .then(|| format!("{} lists no models.", built_in_name(providers::CLAUDE_CODE)));
    Ok(Listing {
        models,
        account: status.email,
        notice,
    })
}

fn claude_code_model(model: &CliModel) -> ModelInfo {
    ModelInfo {
        provider: providers::CLAUDE_CODE.to_owned(),
        provider_name: built_in_name(providers::CLAUDE_CODE),
        group: "lab".to_owned(),
        family: family_of(&model.resolved).to_owned(),
        id: model.value.clone(),
        label: model.display_name.clone(),
        efforts: if model.efforts.is_empty() {
            vec!["none".to_owned()]
        } else {
            model.efforts.clone()
        },
        context_window: None,
        max_output: None,
        free: false,
        note: Some(model.description.clone()).filter(|note| !note.is_empty()),
        stale: false,
        tools: None,
        vision: None,
        price: None,
        api: None,
    }
}

async fn codex_listing() -> Result<Listing, Failure> {
    let Some(program) = bh_codex_cli::locate() else {
        return Err(Failure::Failed(
            "Codex is not installed on this computer.".to_owned(),
        ));
    };
    let status = bh_codex_cli::status(&program).await.map_err(|error| {
        tracing::debug!(%error, "the codex sign-in state is not available");
        Failure::Failed("Codex did not answer. Try again.".to_owned())
    })?;
    if !status.signed_in {
        return Err(Failure::NeedsLogin(
            "Sign in to Codex from Settings to list models.".to_owned(),
        ));
    }
    let models = bh_codex_cli::models(&program).await.map_err(|error| {
        tracing::debug!(%error, "codex models are not available");
        Failure::Failed("Codex could not list its models. Try again.".to_owned())
    })?;
    let models: Vec<ModelInfo> = models.iter().map(codex_model).collect();
    let notice = models
        .is_empty()
        .then(|| format!("{} lists no models.", built_in_name(providers::CODEX)));
    Ok(Listing {
        models,
        account: status.email,
        notice,
    })
}

fn codex_model(model: &CodexModel) -> ModelInfo {
    ModelInfo {
        provider: providers::CODEX.to_owned(),
        provider_name: built_in_name(providers::CODEX),
        group: "lab".to_owned(),
        family: family_of(&model.id).to_owned(),
        id: model.id.clone(),
        label: model.display_name.clone(),
        efforts: if model.efforts.is_empty() {
            vec!["none".to_owned()]
        } else {
            model.efforts.clone()
        },
        context_window: None,
        max_output: None,
        free: false,
        note: Some(model.description.clone()).filter(|note| !note.is_empty()),
        stale: false,
        tools: None,
        vision: None,
        price: None,
        api: None,
    }
}

async fn antigravity_listing() -> Result<Listing, Failure> {
    let provider = AntigravityProvider::connect(&AntigravityConfig::default())
        .await
        .map_err(|error| {
            tracing::debug!(%error, "antigravity models are not available");
            Failure::Failed(
                "The Antigravity hub could not be reached. Start Antigravity, then retry."
                    .to_owned(),
            )
        })?;
    let today = quota::utc_today();
    let models: Vec<ModelInfo> = provider
        .catalog()
        .models()
        .iter()
        .map(|model| antigravity_model(model, &today))
        .collect();
    let notice = models
        .is_empty()
        .then(|| format!("{} lists no models.", built_in_name(providers::ANTIGRAVITY)));
    Ok(Listing {
        models,
        account: Some("local".to_owned()),
        notice,
    })
}

fn antigravity_model(model: &CatalogModel, today: &str) -> ModelInfo {
    ModelInfo {
        provider: providers::ANTIGRAVITY.to_owned(),
        provider_name: built_in_name(providers::ANTIGRAVITY),
        group: "local".to_owned(),
        family: family_of(&model.id).to_owned(),
        id: model.id.clone(),
        label: quota::quota_label(&model.label, model.quota.as_ref(), today),
        efforts: efforts_for(providers::ANTIGRAVITY, &model.id),
        context_window: None,
        max_output: None,
        free: false,
        note: None,
        stale: false,
        tools: None,
        vision: None,
        price: None,
        api: None,
    }
}

fn compatible_specs(state: &AppState, settings: &Settings) -> Vec<ProviderSpec> {
    let mut specs = settings.custom_providers.clone();
    for mut spec in presets::ready() {
        providers::preserve_key_origin(&mut spec, state.store());
        if !specs.iter().any(|own| own.id == spec.id) {
            specs.push(spec);
        }
    }
    specs.retain(|spec| {
        providers::is_listed(settings, &spec.id, providers::key_source(state, spec))
    });
    specs
}

fn compatible_efforts(spec: &ProviderSpec) -> Vec<String> {
    let scale: &[&str] = match spec.reasoning {
        ReasoningStyle::None => &["none"],
        ReasoningStyle::ThinkingToggle(_) => &["none", "high"],
        _ => &["none", "low", "medium", "high"],
    };
    scale.iter().map(|value| (*value).to_owned()).collect()
}

fn listed_model_info(spec: &ProviderSpec, efforts: &[String], model: ListedModel) -> ModelInfo {
    ModelInfo {
        provider: spec.id.clone(),
        provider_name: spec.name.clone(),
        group: group_name(spec.group).to_owned(),
        family: model
            .family
            .unwrap_or_else(|| family_of(&model.id).to_owned()),
        note: note_for(&spec.id, model.free),
        free: model.free,
        id: model.id,
        label: model.label,
        efforts: if model.efforts.is_empty()
            || (spec.group == ProviderGroup::Custom
                && spec.protocol == bh_types::Protocol::OpenAiChat
                && matches!(
                    spec.reasoning,
                    ReasoningStyle::None | ReasoningStyle::ThinkingToggle(_)
                )) {
            efforts.to_vec()
        } else {
            model.efforts
        },
        context_window: model.context_window.or(spec.context_window),
        max_output: model.max_output.or(spec.max_output),
        stale: false,
        tools: model.tools,
        vision: model.vision,
        price: model.price,
        api: model
            .api
            .or_else(|| (!spec.routes.is_empty()).then(|| "chat-completions".to_owned())),
    }
}

fn compatible_key(state: &AppState, spec: &ProviderSpec) -> Result<Option<String>, Failure> {
    let stored = state
        .store()
        .get_compat(&spec.credential_key)
        .inspect_err(|error| {
            tracing::warn!(provider = %spec.id, kind = ?error.kind, "the stored key could not be read");
        })
        .ok()
        .flatten();
    match bh_compat::key_for(spec, stored.as_ref()) {
        KeyState::Usable(key) => Ok(Some(key)),
        KeyState::NotNeeded => Ok(None),
        KeyState::Missing => Ok(spec.env_var.as_deref().and_then(providers::environment_key)),
        KeyState::WrongOrigin => {
            tracing::warn!(
                provider = %spec.id,
                "the stored key belongs to another host, so this provider has no models"
            );
            Err(Failure::Failed(format!(
                "The saved key for {} belongs to another host. Save the key again.",
                spec.name
            )))
        }
    }
}

async fn compatible_models(
    state: &AppState,
    spec: &ProviderSpec,
    key: Option<&str>,
) -> Result<Vec<ModelInfo>, Failure> {
    let accounts = &state.catalog().accounts;
    let mut models = compatible::models(spec, key, accounts.retry()).await?;
    if !models.is_empty()
        && let Some(catalog) = accounts.public().await
        && let Some(dev_key) = spec
            .models_dev_key
            .clone()
            .or_else(|| public::key_for_address(&catalog, &spec.base_url))
    {
        public::enrich(&mut models, &catalog, &dev_key);
    }
    Ok(models)
}

#[derive(Clone)]
enum Source {
    Account(ProviderId),
    Antigravity,
    ClaudeCode,
    Codex,
    Compatible {
        spec: Box<ProviderSpec>,
        key: Result<Option<String>, Failure>,
    },
}

const BUILT_IN_ACCOUNTS: [ProviderId; 3] = [
    ProviderId::Anthropic,
    ProviderId::OpenAi,
    ProviderId::Gemini,
];

fn stored_credential(state: &AppState, provider: ProviderId, mode: Mode) -> Option<Credential> {
    state
        .store()
        .get(provider, mode)
        .inspect_err(|error| {
            tracing::warn!(
                provider = providers::built_in_key(provider),
                kind = ?error.kind,
                "a stored credential could not be read"
            );
        })
        .ok()
        .flatten()
}

fn account_target(state: &AppState, provider: ProviderId) -> Option<Target> {
    let sign_in = stored_credential(state, provider, Mode::OAuth);
    let api_key = stored_credential(state, provider, Mode::ApiKey)
        .or_else(|| providers::environment_api_key(provider).map(Credential::ApiKey));
    let credential = match (sign_in, api_key) {
        (Some(_), Some(api_key)) if state.refresher().is_revoked(provider) => api_key,
        (Some(sign_in), _) => sign_in,
        (None, api_key) => api_key?,
    };
    let key = providers::built_in_key(provider);
    Some(Target {
        provider: key.to_owned(),
        name: built_in_name(key),
        account: account_fingerprint(&state.catalog().salt, provider, &credential),
    })
}

fn active(state: &AppState) -> Vec<(Target, Source)> {
    let settings = state.settings();
    let mut active: Vec<(Target, Source)> = BUILT_IN_ACCOUNTS
        .into_iter()
        .filter_map(|provider| {
            account_target(state, provider).map(|target| (target, Source::Account(provider)))
        })
        .collect();
    active.extend(compatible_specs(state, &settings).into_iter().map(|spec| {
        let key = compatible_key(state, &spec);
        let account = key.as_ref().ok().map(|key| {
            compatible_fingerprint(
                &state.catalog().salt,
                &spec.id,
                &spec.base_url,
                key.as_deref(),
            )
        });
        (
            Target {
                provider: spec.id.clone(),
                name: spec.name.clone(),
                account,
            },
            Source::Compatible {
                spec: Box::new(spec),
                key,
            },
        )
    }));
    if bh_claude_cli::locate().is_some() {
        active.push((
            Target {
                provider: providers::CLAUDE_CODE.to_owned(),
                name: built_in_name(providers::CLAUDE_CODE),
                account: Some("local".to_owned()),
            },
            Source::ClaudeCode,
        ));
    }
    if bh_codex_cli::locate().is_some() {
        active.push((
            Target {
                provider: providers::CODEX.to_owned(),
                name: built_in_name(providers::CODEX),
                account: Some("local".to_owned()),
            },
            Source::Codex,
        ));
    }
    active.push((
        Target {
            provider: providers::ANTIGRAVITY.to_owned(),
            name: built_in_name(providers::ANTIGRAVITY),
            account: Some("local".to_owned()),
        },
        Source::Antigravity,
    ));
    active
}

async fn off_thread<R: Send + 'static>(
    app: &AppHandle,
    read: impl FnOnce(&AppState) -> R + Send + 'static,
) -> Result<R, tauri::Error> {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || read(app.state::<AppState>().inner())).await
}

fn unreadable_credentials(error: &tauri::Error) -> Failure {
    tracing::warn!(%error, "the stored credentials could not be read");
    Failure::Failed("The saved credentials could not be read.".to_owned())
}

async fn fetch(
    app: Option<&AppHandle>,
    state: &AppState,
    target: &Target,
    source: &Source,
) -> Result<Listing, Failure> {
    match source {
        Source::Account(provider) => {
            let id = *provider;
            let api_key = match app {
                Some(app) => off_thread(app, move |state| {
                    providers::stored_api_key(state.store(), id)
                })
                .await
                .map_err(|error| unreadable_credentials(&error))?,
                None => providers::stored_api_key(state.store(), id),
            }
            .map_err(|error| {
                tracing::warn!(kind = ?error.kind, "a stored api key could not be read");
                Failure::Failed("The saved API key could not be read.".to_owned())
            })?;
            let listed = state
                .catalog()
                .accounts
                .models(state.refresher(), state.store(), *provider, api_key)
                .await?;
            Ok(Listing {
                account: account_fingerprint(&state.catalog().salt, *provider, &listed.credential),
                models: listed.models,
                notice: listed.notice.map(str::to_owned),
            })
        }
        Source::Antigravity => antigravity_listing().await,
        Source::ClaudeCode => claude_code_listing().await,
        Source::Codex => codex_listing().await,
        Source::Compatible { spec, key } => {
            let key = key.clone()?;
            let models = compatible_models(state, spec, key.as_deref()).await?;
            let notice = models
                .is_empty()
                .then(|| format!("{} lists no models.", spec.name));
            Ok(Listing {
                models,
                account: target.account.clone(),
                notice,
            })
        }
    }
}

async fn active_off_thread(app: &AppHandle) -> Result<Vec<(Target, Source)>, ErrorEnvelope> {
    off_thread(app, active).await.map_err(|error| {
        tracing::warn!(%error, "the provider credentials could not be read");
        ErrorEnvelope {
            code: ErrorCode::Internal,
            message: "The saved credentials could not be read. Try again.".to_owned(),
            retryable: true,
            user_action: Some(UserAction::Retry),
            request_id: None,
            correlation_id: "catalog".to_owned(),
        }
    })
}

fn spawn_refresh(app: &AppHandle, target: Target, source: Source, claim: Claim) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let state = state.inner();
        let changed = state
            .catalog()
            .registry
            .refresh(&target, claim, fetch(Some(&app), state, &target, &source))
            .await;
        if changed && let Err(error) = app.emit(MODELS_CHANGED, &target.provider) {
            tracing::warn!(%error, "the model list change could not be announced");
        }
    });
}

fn models_dev_key(provider: &str) -> Option<String> {
    BUILT_IN_ACCOUNTS
        .into_iter()
        .find(|id| providers::built_in_key(*id) == provider)
        .map(|id| accounts::models_dev_key(id).to_owned())
        .or_else(|| {
            presets::ready()
                .into_iter()
                .find(|spec| spec.id == provider)?
                .models_dev_key
        })
}

pub(crate) async fn learn_price(state: &AppState, settings: &Settings) {
    let catalog = state.catalog();
    let known = || catalog.price(&settings.provider, &settings.model).is_some();
    if known() {
        return;
    }
    if models_dev_key(&settings.provider).is_some() {
        catalog.accounts.public_catalog().get(FIRST_LIST_WAIT).await;
        if known() {
            return;
        }
    }
    let Some((target, source)) = active(state).into_iter().find(|(target, source)| {
        target.provider == settings.provider
            && matches!(source, Source::Account(_) | Source::Compatible { .. })
    }) else {
        return;
    };
    let registry = &catalog.registry;
    let listed = async {
        if let Some(claim) = registry.claim(&target) {
            registry
                .refresh(&target, claim, fetch(None, state, &target, &source))
                .await;
        } else {
            registry
                .wait_while_loading(&[&target], FIRST_LIST_WAIT)
                .await;
        }
    };
    if tokio::time::timeout(FIRST_LIST_WAIT, listed).await.is_err() {
        tracing::warn!(provider = %target.provider, "the price list took too long to arrive");
    }
}

pub(crate) async fn collect(
    app: &AppHandle,
    state: &AppState,
) -> Result<Vec<ModelInfo>, ErrorEnvelope> {
    let active = active_off_thread(app).await?;
    let registry = &state.catalog().registry;
    for (target, source) in &active {
        if let Some(claim) = registry.claim(target) {
            spawn_refresh(app, target.clone(), source.clone(), claim);
        }
    }
    let targets: Vec<&Target> = active.iter().map(|(target, _)| target).collect();
    if !registry.wait_while_loading(&targets, FIRST_LIST_WAIT).await {
        tracing::info!("some model lists are still loading");
    }
    let models: Vec<ModelInfo> = registry
        .snapshot(&targets)
        .into_iter()
        .flat_map(|view| view.models)
        .collect();
    let count = |provider: &str| {
        models
            .iter()
            .filter(|model| model.provider == provider)
            .count()
    };
    let compatible = models.iter().filter(|model| model.group != "lab").count();
    tracing::info!(
        anthropic = count("anthropic"),
        openai = count("openai"),
        gemini = count("gemini"),
        claude_code = count(providers::CLAUDE_CODE),
        codex = count(providers::CODEX),
        antigravity = count(providers::ANTIGRAVITY),
        compatible,
        stale = models.iter().filter(|model| model.stale).count(),
        "model list ready"
    );
    Ok(models)
}

#[tauri::command]
pub async fn models_list(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<ModelInfo>, ErrorEnvelope> {
    collect(&app, state.inner()).await
}

#[tauri::command]
pub async fn models_refresh(
    app: AppHandle,
    state: State<'_, AppState>,
    provider: Option<String>,
) -> Result<Vec<ModelInfo>, ErrorEnvelope> {
    state.catalog().registry.expire(provider.as_deref());
    collect(&app, state.inner()).await
}

#[tauri::command]
pub async fn provider_status(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<ProviderStatus>, ErrorEnvelope> {
    let active = active_off_thread(&app).await?;
    let targets: Vec<&Target> = active.iter().map(|(target, _)| target).collect();
    Ok(state
        .catalog()
        .registry
        .snapshot(&targets)
        .into_iter()
        .map(|view| view.status)
        .collect())
}

#[tauri::command]
pub fn project_pick(state: State<'_, AppState>) -> Result<Option<ProjectEntry>, ErrorEnvelope> {
    let Some(directory) = rfd::FileDialog::new()
        .set_title("Choose a project folder")
        .pick_folder()
    else {
        return Ok(None);
    };
    let mut settings = state.settings();
    let picked = add_project(&mut settings, &directory);
    state.replace_settings(settings)?;
    Ok(Some(picked))
}

pub(crate) fn add_project(settings: &mut Settings, directory: &std::path::Path) -> ProjectEntry {
    let known = directory.canonicalize().ok();
    let existing = settings.projects.iter().find(|project| {
        let listed = std::path::Path::new(&project.path);
        listed == directory || (known.is_some() && listed.canonicalize().ok() == known)
    });
    let picked = if let Some(existing) = existing {
        existing.clone()
    } else {
        let path = directory.display().to_string();
        let name = directory
            .file_name()
            .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
        let entry = ProjectEntry {
            id: path.clone(),
            name,
            path,
        };
        settings.projects.push(entry.clone());
        entry
    };
    settings.active_project = Some(picked.id.clone());
    picked
}

#[tauri::command(async)]
pub fn project_remove(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<ProjectEntry>, ErrorEnvelope> {
    let mut settings = state.settings();
    settings.projects.retain(|project| project.id != id);
    if settings.active_project.as_deref() == Some(id.as_str()) {
        settings.active_project = settings.projects.first().map(|project| project.id.clone());
    }
    state.replace_settings(settings)?;
    Ok(state.settings().projects)
}

#[tauri::command(async)]
pub fn project_rename(
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> Result<Vec<ProjectEntry>, ErrorEnvelope> {
    let name = name.trim();
    if name.is_empty() {
        return Err(errors::invalid_request(
            "A project name cannot be empty.",
            "project",
        ));
    }
    let mut settings = state.settings();
    let Some(project) = settings
        .projects
        .iter_mut()
        .find(|project| project.id == id)
    else {
        return Err(errors::invalid_request(
            "That project is not in the list any more.",
            "project",
        ));
    };
    project.name = name.chars().take(PROJECT_NAME_MAX).collect();
    state.replace_settings(settings)?;
    Ok(state.settings().projects)
}

#[tauri::command(async)]
pub fn projects_list(state: State<'_, AppState>) -> Vec<ProjectEntry> {
    state.settings().projects
}

#[cfg(test)]
mod tests {
    use bh_types::{AuthStyle, ModelSource, Protocol, ProviderGroup, ProviderSpec, ReasoningStyle};

    use bh_compat::{ListedModel, family_of, presets};

    use super::{
        ModelInfo, add_project, built_in_model, compatible_efforts, group_for, group_name,
        listed_model_info, supported_efforts,
    };

    #[tokio::test]
    async fn a_run_without_a_window_learns_the_price_of_its_model() {
        let scratch = super::scratch::Scratch::new("learn-price");
        let server = super::test_server::serve(|_| {
            super::test_server::Reply::json(
                200,
                &serde_json::json!({
                    "fake": { "models": { "fake-model": { "cost": { "input": 3, "output": 15 } } } },
                    "vercel": { "models": { "maker/model": { "cost": { "input": 1, "output": 2 } } } }
                }),
            )
        })
        .await;
        let provider = serde_json::from_value(serde_json::json!({
            "id": "fake", "name": "Fake", "group": "local",
            "base_url": format!("{}/v1", server.base),
            "protocol": "openai_chat", "auth": { "kind": "none" },
            "models": { "kind": "static" }, "static_models": ["fake-model"],
            "models_dev_key": "fake", "credential_key": "fake"
        }))
        .unwrap();
        let settings = bh_config::Settings {
            provider: "fake".to_owned(),
            model: "fake-model".to_owned(),
            custom_providers: vec![provider],
            ..bh_config::Settings::default()
        };
        let file = scratch.cache_file();
        let folder = file.parent().unwrap();
        std::fs::create_dir_all(folder).unwrap();
        let catalog = super::Catalog {
            registry: super::Registry::new(super::DiskCache::new(file.clone())),
            accounts: super::Accounts::new(
                super::Sources::default(),
                super::PublicCatalog::new(format!("{}/api.json", server.base)),
            ),
            salt: super::FingerprintSalt::load_or_create(&folder.join("salt.bin")),
        };
        let state = crate::commands::AppState::with_history(Err("not needed".to_owned()))
            .with_settings(folder.join("settings.json"), settings.clone())
            .with_catalog(catalog);
        assert_eq!(state.catalog().price("fake", "fake-model"), None);
        super::learn_price(&state, &settings).await;
        let price = state.catalog().price("fake", "fake-model").unwrap();
        assert_eq!(price.base.input, 3_000_000);
        assert_eq!(price.base.output, 15_000_000);
        let gateway = bh_config::Settings {
            provider: "vercel".to_owned(),
            model: "maker/model".to_owned(),
            ..settings.clone()
        };
        super::learn_price(&state, &gateway).await;
        let price = state.catalog().price("vercel", "maker/model").unwrap();
        assert_eq!(price.base.output, 2_000_000);
        super::learn_price(&state, &settings).await;
        assert_eq!(server.hits_on("/api.json"), 1);
    }

    #[test]
    fn a_claude_code_model_without_levels_offers_none() {
        let model = bh_claude_cli::CliModel {
            value: "haiku".to_owned(),
            resolved: "claude-haiku-4-5".to_owned(),
            display_name: "Haiku".to_owned(),
            description: String::new(),
            efforts: Vec::new(),
            fast_mode: false,
        };
        assert_eq!(super::claude_code_model(&model).efforts, names(&["none"]));
    }

    #[test]
    fn a_codex_model_keeps_the_levels_the_command_reports() {
        let model = bh_codex_cli::CodexModel {
            id: "gpt-5.6-luna".to_owned(),
            display_name: "GPT-5.6-Luna".to_owned(),
            description: String::new(),
            efforts: names(&["low", "max"]),
            default_effort: "medium".to_owned(),
            is_default: false,
            vision: true,
        };
        let info = super::codex_model(&model);
        assert_eq!(info.efforts, names(&["low", "max"]));
        assert_eq!(info.provider, super::providers::CODEX);
        assert_eq!(info.label, "GPT-5.6-Luna");
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_requested_effort_is_clamped_to_the_catalog_list_when_the_model_is_known() {
        use bh_types::Effort;
        let fallback = [Effort::None, Effort::Low, Effort::Medium, Effort::High];
        let known = supported_efforts(Some(names(&["none", "low", "medium", "high"])), &fallback);
        assert_eq!(Effort::Xhigh.clamp_to(&known), Effort::High);
        let wide = supported_efforts(Some(names(&["low", "high", "max"])), &fallback);
        assert_eq!(Effort::Max.clamp_to(&wide), Effort::Max);
    }

    #[test]
    fn a_model_missing_from_the_catalog_falls_back_to_the_provider_capabilities() {
        use bh_types::Effort;
        let fallback = [Effort::None, Effort::Low, Effort::Medium];
        for listed in [None, Some(names(&[])), Some(names(&["turbo"]))] {
            let supported = supported_efforts(listed, &fallback);
            assert_eq!(supported, fallback);
            assert_eq!(Effort::Xhigh.clamp_to(&supported), Effort::Medium);
            assert_eq!(Effort::None.clamp_to(&supported), Effort::None);
        }
    }

    fn model(provider: &str, group: &str, id: &str) -> ModelInfo {
        ModelInfo {
            provider: provider.to_owned(),
            provider_name: provider.to_owned(),
            group: group.to_owned(),
            family: family_of(id).to_owned(),
            id: id.to_owned(),
            label: id.to_owned(),
            efforts: Vec::new(),
            context_window: None,
            max_output: None,
            free: false,
            note: None,
            stale: false,
            tools: None,
            vision: None,
            price: None,
            api: None,
        }
    }

    fn listed(id: &str, free: bool) -> ListedModel {
        ListedModel {
            id: id.to_owned(),
            label: id.to_owned(),
            family: None,
            api: None,
            context_window: None,
            max_output: None,
            efforts: Vec::new(),
            free,
            tools: None,
            vision: None,
            price: None,
        }
    }

    #[test]
    fn a_listed_model_carries_its_provider_name_and_price_tier() {
        let zen = presets::find("opencode").expect("the open code preset");
        let go = presets::find("opencode-go").expect("the go preset");
        let efforts = compatible_efforts(&zen);
        let free = listed_model_info(&zen, &efforts, listed("big-pickle", true));
        assert_eq!(free.provider, "opencode");
        assert_eq!(free.provider_name, "OpenCode");
        assert_eq!(free.group, "gateway");
        assert!(free.free);
        assert!(free.note.is_some());
        let paid = listed_model_info(&zen, &efforts, listed("glm-5.3", false));
        assert!(!paid.free);
        assert_eq!(paid.note, None);
        let priced = bh_types::Price {
            base: bh_types::Rates {
                input: 1,
                ..bh_types::Rates::default()
            },
            ..bh_types::Price::default()
        };
        let own = listed_model_info(
            &zen,
            &efforts,
            ListedModel {
                price: Some(priced),
                ..listed("glm-5.3", false)
            },
        );
        assert_eq!(own.price, Some(priced));
        let go_free = listed_model_info(&go, &efforts, listed("beam-free", true));
        assert_eq!(go_free.provider, "opencode-go");
        assert_eq!(go_free.provider_name, "OpenCode Go");
        assert!(go_free.free);
        assert_eq!(go_free.note, None);
    }

    #[test]
    fn built_in_models_are_named_after_their_provider() {
        let listed = built_in_model(
            "anthropic",
            super::Listed {
                id: "claude-opus-5-5".to_owned(),
                label: None,
                context_window: Some(1_000_000),
                max_output: None,
                efforts: None,
            },
        );
        assert_eq!(listed.provider_name, "Anthropic");
        assert_eq!(listed.label, "claude-opus-5-5");
        assert_eq!(
            listed.efforts,
            ["none", "low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(listed.context_window, Some(1_000_000));
        assert_eq!(super::built_in_name("gemini"), "Google");
        assert_eq!(super::built_in_name("antigravity"), "Antigravity");
    }

    #[test]
    fn the_model_info_wire_shape_names_the_new_fields() {
        let mut free = model("opencode", "gateway", "big-pickle");
        free.provider_name = "OpenCode".to_owned();
        free.free = true;
        let wire = serde_json::to_value(&free).expect("a model serializes");
        assert_eq!(wire["providerName"], "OpenCode");
        assert_eq!(wire["free"], true);
        assert!(wire["note"].is_null());
        assert_eq!(wire["group"], "gateway");
        assert_eq!(wire["stale"], false);
    }

    fn spec(reasoning: ReasoningStyle) -> ProviderSpec {
        ProviderSpec {
            id: "example".to_owned(),
            name: "Example".to_owned(),
            group: ProviderGroup::Gateway,
            base_url: "https://api.example.com/v1".to_owned(),
            protocol: Protocol::OpenAiChat,
            auth: AuthStyle::Bearer,
            extra_headers: Vec::new(),
            models: ModelSource::Static,
            static_models: Vec::new(),
            models_dev_key: None,
            reasoning,
            reasoning_delta_fields: Vec::new(),
            credential_key: "example".to_owned(),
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
    fn a_built_in_model_gets_a_conservative_tool_rule() {
        assert_eq!(
            super::known_tools("anthropic", "claude-sonnet-4-5"),
            Some(true)
        );
        assert_eq!(super::known_tools("openai", "gpt-4o"), Some(true));
        assert_eq!(super::known_tools("openai", "gpt-5-codex"), Some(true));
        assert_eq!(super::known_tools("openai", "o3-mini"), Some(true));
        assert_eq!(super::known_tools("gemini", "gemini-2.5-pro"), Some(true));
        assert_eq!(super::known_tools("openai", "o1-mini"), None);
        assert_eq!(super::known_tools("openai", "text-embedding-3-large"), None);
        assert_eq!(super::known_tools("antigravity", "claude-sonnet-4"), None);
    }

    #[test]
    fn a_listed_model_keeps_the_tool_flag_it_published() {
        let spec = spec(ReasoningStyle::None);
        let mut published = listed("with-tools", false);
        published.tools = Some(true);
        let info = listed_model_info(&spec, &[], published);
        assert_eq!(info.tools, Some(true));
        let unknown = listed_model_info(&spec, &[], listed("plain", false));
        assert_eq!(unknown.tools, None);
    }

    #[test]
    fn a_built_in_model_with_a_known_family_is_marked_and_the_rest_is_unknown() {
        let claude = super::accounts::Listed {
            id: "claude-sonnet-4-5".to_owned(),
            label: None,
            context_window: None,
            max_output: None,
            efforts: None,
        };
        assert_eq!(built_in_model("anthropic", claude).tools, Some(true));
        let unknown = super::accounts::Listed {
            id: "mystery-model".to_owned(),
            label: None,
            context_window: None,
            max_output: None,
            efforts: None,
        };
        assert_eq!(built_in_model("anthropic", unknown).tools, None);
    }

    #[test]
    fn the_model_wire_carries_the_tool_flag() {
        let wire = serde_json::to_value(model("openai", "lab", "gpt-4o")).unwrap();
        assert_eq!(wire["tools"], serde_json::Value::Null);
        let mut marked = model("openai", "lab", "gpt-4o");
        marked.tools = Some(true);
        let wire = serde_json::to_value(marked).unwrap();
        assert_eq!(wire["tools"], serde_json::json!(true));
    }

    #[test]
    fn groups_follow_the_provider_they_belong_to() {
        assert_eq!(group_for("anthropic"), "lab");
        assert_eq!(group_for("openai"), "lab");
        assert_eq!(group_for("gemini"), "lab");
        assert_eq!(group_for("antigravity"), "local");
        assert_eq!(group_for("openrouter"), "custom");
        assert_eq!(group_name(ProviderGroup::Gateway), "gateway");
        assert_eq!(group_name(ProviderGroup::Local), "local");
    }

    #[test]
    fn a_compatible_provider_without_reasoning_offers_one_effort() {
        assert_eq!(compatible_efforts(&spec(ReasoningStyle::None)), ["none"]);
        let reasoning = compatible_efforts(&spec(ReasoningStyle::EffortField("effort".to_owned())));
        assert_eq!(reasoning, ["none", "low", "medium", "high"]);
    }

    #[test]
    fn adding_the_same_folder_twice_keeps_one_project() {
        let folder = std::env::temp_dir().join(format!("bh-add-project-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut settings = bh_config::Settings::default();
        let first = add_project(&mut settings, &folder);
        settings.active_project = None;
        let again = add_project(
            &mut settings,
            std::path::Path::new(&format!(
                "{}{}",
                folder.display(),
                std::path::MAIN_SEPARATOR
            )),
        );
        assert_eq!(settings.projects.len(), 1);
        assert_eq!(again, first);
        assert_eq!(settings.active_project.as_deref(), Some(first.id.as_str()));
        #[cfg(windows)]
        {
            let shouted = add_project(
                &mut settings,
                std::path::Path::new(&folder.display().to_string().to_uppercase()),
            );
            assert_eq!(shouted, first);
            assert_eq!(settings.projects.len(), 1);
        }
        std::fs::remove_dir_all(folder).ok();
    }
}
