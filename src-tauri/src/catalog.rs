#![allow(clippy::needless_pass_by_value)]

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use bh_antigravity::{AntigravityConfig, AntigravityProvider, CatalogModel, Quota};
use bh_auth::{Credential, Mode, ProviderId};
use bh_compat::{KeyState, ListedModel, family_of, presets};
use bh_config::{ProjectEntry, Settings};
use bh_types::{ProviderGroup, ProviderSpec, ReasoningStyle, ipc::ErrorEnvelope};
use reqwest::{RequestBuilder, header::HeaderValue};
use serde::Serialize;
use tauri::State;

use crate::{commands::AppState, providers};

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

fn costs_nothing(price: Option<&serde_json::Value>) -> bool {
    price
        .and_then(serde_json::Value::as_f64)
        .is_some_and(|price| price.abs() < f64::EPSILON)
}

fn public_free(entry: &serde_json::Value) -> bool {
    let cost = entry.get("cost");
    costs_nothing(cost.and_then(|cost| cost.get("input")))
        && costs_nothing(cost.and_then(|cost| cost.get("output")))
}

fn group_for(provider: &str) -> &'static str {
    match provider {
        "anthropic" | "openai" | "gemini" => "lab",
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

fn efforts_for(provider: &str) -> Vec<String> {
    let scale: &[&str] = match provider {
        "anthropic" => &["none", "low", "medium", "high", "xhigh"],
        providers::ANTIGRAVITY => &["none"],
        _ => &["none", "low", "medium", "high"],
    };
    scale.iter().map(|value| (*value).to_owned()).collect()
}

const ANTHROPIC_DEFAULTS: [(&str, &str); 3] = [
    ("claude-opus-5-5", "Claude Opus 5.5"),
    ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
    ("claude-haiku-4-5", "Claude Haiku 4.5"),
];
const OPENAI_DEFAULTS: [(&str, &str); 3] = [
    ("gpt-5-codex", "GPT-5 Codex"),
    ("codex-mini-latest", "Codex mini"),
    ("gpt-5.1-codex-max", "GPT-5.1 Codex Max"),
];
const GEMINI_DEFAULTS: [(&str, &str); 5] = [
    ("gemini-4-neon", "Gemini 4 Neon"),
    ("gemini-4-hydrogen", "Gemini 4 Hydrogen"),
    ("gemini-4-argon", "Gemini 4 Argon"),
    ("gemini-3.1-pro-preview", "Gemini 3.1 Pro"),
    ("gemini-2.5-pro", "Gemini 2.5 Pro"),
];

fn defaults(provider: ProviderId) -> Vec<ModelInfo> {
    let name = match provider {
        ProviderId::Anthropic => "anthropic",
        ProviderId::OpenAi => "openai",
        ProviderId::Gemini => "gemini",
    };
    let table: &[(&str, &str)] = match provider {
        ProviderId::Anthropic => &ANTHROPIC_DEFAULTS,
        ProviderId::OpenAi => &OPENAI_DEFAULTS,
        ProviderId::Gemini => &GEMINI_DEFAULTS,
    };
    table
        .iter()
        .map(|(id, label)| ModelInfo {
            provider: name.to_owned(),
            provider_name: built_in_name(name),
            group: group_for(name).to_owned(),
            family: family_of(id).to_owned(),
            id: (*id).to_owned(),
            label: (*label).to_owned(),
            efforts: efforts_for(name),
            context_window: None,
            max_output: None,
            free: false,
            note: None,
        })
        .collect()
}

const USER_AGENT: &str = concat!("BarryHarness/", env!("CARGO_PKG_VERSION"));

fn client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(USER_AGENT)
        .build()
        .inspect_err(|error| tracing::warn!(%error, "the model list client could not start"))
        .ok()
}

fn with_secret(request: RequestBuilder, name: &'static str, value: &str) -> RequestBuilder {
    if let Ok(mut header) = HeaderValue::from_str(value) {
        header.set_sensitive(true);
        request.header(name, header)
    } else {
        tracing::warn!(
            header = name,
            "a stored credential is not a valid header value"
        );
        request
    }
}

fn bearer(request: RequestBuilder, token: &str) -> RequestBuilder {
    with_secret(request, "authorization", &format!("Bearer {token}"))
}

fn credential(state: &AppState, provider: ProviderId, mode: Mode) -> Option<Credential> {
    state.store().get(provider, mode).ok().flatten()
}

fn env_key(provider: ProviderId) -> Option<String> {
    let name = match provider {
        ProviderId::Anthropic => providers::ANTHROPIC_KEY_VARIABLE,
        ProviderId::OpenAi => providers::OPENAI_KEY_VARIABLE,
        ProviderId::Gemini => providers::GEMINI_KEY_VARIABLE,
    };
    std::env::var(name)
        .ok()
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty())
}

async fn anthropic_models(state: &AppState) -> Vec<ModelInfo> {
    let oauth = credential(state, ProviderId::Anthropic, Mode::OAuth);
    let key = credential(state, ProviderId::Anthropic, Mode::ApiKey)
        .or_else(|| env_key(ProviderId::Anthropic).map(Credential::ApiKey));
    let Some(client) = client() else {
        return fallback(ProviderId::Anthropic).await;
    };
    let mut request = client.get("https://api.anthropic.com/v1/models?limit=100");
    request = match (&oauth, &key) {
        (Some(Credential::OAuth(tokens)), _) => bearer(request, &tokens.access)
            .header("anthropic-beta", bh_anthropic::OAUTH_BETA)
            .header("x-app", "cli")
            .header("user-agent", bh_anthropic::CLAUDE_CODE_AGENT),
        (_, Some(Credential::ApiKey(key))) => with_secret(request, "x-api-key", key),
        _ => return fallback(ProviderId::Anthropic).await,
    };
    let response = request
        .header("anthropic-version", bh_anthropic::ANTHROPIC_VERSION)
        .send()
        .await;
    match response {
        Ok(response) if response.status().is_success() => {
            let body = read_json(response).await;
            let models = parse_list(&body, "data", "id", "display_name", "anthropic");
            if models.is_empty() {
                tracing::warn!("anthropic returned no models, using the built-in list");
                fallback(ProviderId::Anthropic).await
            } else {
                models
            }
        }
        Ok(response) => {
            tracing::warn!(status = %response.status(), "anthropic models could not be listed");
            fallback(ProviderId::Anthropic).await
        }
        Err(error) => {
            tracing::warn!(error = %error.without_url(), "anthropic models could not be listed");
            fallback(ProviderId::Anthropic).await
        }
    }
}

async fn openai_models(state: &AppState) -> Vec<ModelInfo> {
    let oauth = credential(state, ProviderId::OpenAi, Mode::OAuth);
    let key = credential(state, ProviderId::OpenAi, Mode::ApiKey)
        .or_else(|| env_key(ProviderId::OpenAi).map(Credential::ApiKey));
    let Some(Credential::ApiKey(key)) = key else {
        let Some(Credential::OAuth(tokens)) = oauth else {
            return fallback(ProviderId::OpenAi).await;
        };
        let Some(account) = tokens.account_id.clone() else {
            return fallback(ProviderId::OpenAi).await;
        };
        let Some(client) = client() else {
            return fallback(ProviderId::OpenAi).await;
        };
        let probe = bearer(
            client.get("https://chatgpt.com/backend-api/codex/models"),
            &tokens.access,
        )
        .header("chatgpt-account-id", account)
        .header("originator", "codex_cli_rs")
        .header("user-agent", bh_openai::CHATGPT_USER_AGENT)
        .header("session_id", codex_session_id())
        .send()
        .await;
        return match probe {
            Ok(probe) if probe.status().is_success() => {
                let body = read_json(probe).await;
                tracing::info!(
                    shape = %body.to_string().chars().take(400).collect::<String>(),
                    "chatgpt model probe"
                );
                let mut models = parse_list(&body, "models", "id", "name", "openai");
                models.extend(parse_list(&body, "data", "id", "id", "openai"));
                models.extend(parse_list(&body, "data", "slug", "display_name", "openai"));
                if models.is_empty() {
                    fallback(ProviderId::OpenAi).await
                } else {
                    models
                }
            }
            Ok(probe) => {
                tracing::warn!(status = %probe.status(), "chatgpt model probe failed");
                fallback(ProviderId::OpenAi).await
            }
            Err(error) => {
                tracing::warn!(error = %error.without_url(), "chatgpt model probe failed");
                fallback(ProviderId::OpenAi).await
            }
        };
    };
    let Some(client) = client() else {
        return fallback(ProviderId::OpenAi).await;
    };
    let response = bearer(client.get("https://api.openai.com/v1/models"), &key)
        .send()
        .await;
    match response {
        Ok(response) if response.status().is_success() => {
            let body = read_json(response).await;
            let mut models = parse_list(&body, "data", "id", "id", "openai");
            models.retain(|model| {
                model.id.starts_with("gpt-5")
                    || model.id.starts_with("gpt-4.1")
                    || model.id.starts_with("o4")
            });
            if models.is_empty() {
                fallback(ProviderId::OpenAi).await
            } else {
                models
            }
        }
        Ok(response) => {
            tracing::warn!(status = %response.status(), "openai models could not be listed");
            fallback(ProviderId::OpenAi).await
        }
        Err(error) => {
            tracing::warn!(error = %error.without_url(), "openai models could not be listed");
            fallback(ProviderId::OpenAi).await
        }
    }
}

async fn gemini_models(state: &AppState) -> Vec<ModelInfo> {
    let oauth = credential(state, ProviderId::Gemini, Mode::OAuth);
    let key = credential(state, ProviderId::Gemini, Mode::ApiKey)
        .or_else(|| env_key(ProviderId::Gemini).map(Credential::ApiKey));
    let Some(client) = client() else {
        return fallback(ProviderId::Gemini).await;
    };
    let request =
        client.get("https://generativelanguage.googleapis.com/v1beta/models?pageSize=200");
    let request = match (&oauth, &key) {
        (Some(Credential::OAuth(tokens)), _) => bearer(request, &tokens.access),
        (_, Some(Credential::ApiKey(key))) => with_secret(request, "x-goog-api-key", key),
        _ => request,
    };
    let response = request.send().await;
    match response {
        Ok(response) if response.status().is_success() => {
            let body = read_json(response).await;
            let mut models = parse_list(&body, "models", "name", "displayName", "gemini");
            for model in &mut models {
                if let Some(stripped) = model.id.strip_prefix("models/") {
                    model.id = stripped.to_owned();
                }
            }
            if models.is_empty() {
                fallback(ProviderId::Gemini).await
            } else {
                models
            }
        }
        Ok(response) => {
            tracing::warn!(status = %response.status(), "gemini models could not be listed");
            probe_cloud_code(oauth.as_ref()).await
        }
        Err(error) => {
            tracing::warn!(error = %error.without_url(), "gemini models could not be listed");
            probe_cloud_code(oauth.as_ref()).await
        }
    }
}

async fn probe_cloud_code(oauth: Option<&Credential>) -> Vec<ModelInfo> {
    let Some(Credential::OAuth(tokens)) = oauth else {
        return fallback(ProviderId::Gemini).await;
    };
    let Some(client) = client() else {
        return fallback(ProviderId::Gemini).await;
    };
    let probe = bearer(
        client.post("https://cloudcode-pa.googleapis.com/v1internal:fetchAvailableModels"),
        &tokens.access,
    )
    .header("content-type", "application/json")
    .body("{}")
    .send()
    .await;
    match probe {
        Ok(probe) if probe.status().is_success() => {
            let body = read_json(probe).await;
            tracing::info!(
                shape = %body.to_string().chars().take(400).collect::<String>(),
                "cloud code model probe"
            );
            let mut models = parse_list(&body, "models", "name", "displayName", "gemini");
            models.extend(parse_list(
                &body,
                "availableModels",
                "model",
                "displayName",
                "gemini",
            ));
            models.extend(parse_list(&body, "data", "id", "name", "gemini"));
            if models.is_empty() {
                fallback(ProviderId::Gemini).await
            } else {
                models
            }
        }
        Ok(probe) => {
            tracing::warn!(status = %probe.status(), "cloud code model probe failed");
            fallback(ProviderId::Gemini).await
        }
        Err(error) => {
            tracing::warn!(error = %error.without_url(), "cloud code model probe failed");
            fallback(ProviderId::Gemini).await
        }
    }
}

async fn antigravity_models() -> Vec<ModelInfo> {
    match AntigravityProvider::connect(&AntigravityConfig::default()).await {
        Ok(provider) => {
            let today = utc_today();
            provider
                .catalog()
                .models()
                .iter()
                .map(|model| antigravity_model(model, &today))
                .collect()
        }
        Err(error) => {
            tracing::debug!(%error, "antigravity models are not available");
            Vec::new()
        }
    }
}

fn antigravity_model(model: &CatalogModel, today: &str) -> ModelInfo {
    ModelInfo {
        provider: providers::ANTIGRAVITY.to_owned(),
        provider_name: built_in_name(providers::ANTIGRAVITY),
        group: "local".to_owned(),
        family: family_of(&model.id).to_owned(),
        id: model.id.clone(),
        label: quota_label(&model.label, model.quota.as_ref(), today),
        efforts: efforts_for(providers::ANTIGRAVITY),
        context_window: None,
        max_output: None,
        free: false,
        note: None,
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn utc_today() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() / 86_400);
    civil_date(days)
}

fn civil_date(days_since_epoch: u64) -> String {
    let shifted = days_since_epoch + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn reset_moment(time: &str, today: &str) -> Option<String> {
    if !time.ends_with('Z') {
        return None;
    }
    let date = time.get(..10)?;
    let clock = time.get(11..16)?;
    if date == today {
        return Some(format!("{clock} UTC"));
    }
    let month: usize = date.get(5..7)?.parse().ok()?;
    let name = MONTHS.get(month.checked_sub(1)?)?;
    let day: u32 = date.get(8..10)?.parse().ok()?;
    Some(format!("{name} {day}, {clock} UTC"))
}

fn quota_label(label: &str, quota: Option<&Quota>, today: &str) -> String {
    let reset = quota
        .and_then(|quota| quota.reset_time.as_deref())
        .and_then(|time| reset_moment(time, today));
    match quota {
        Some(quota) if quota.remaining_fraction <= 0.0 => match reset {
            Some(moment) => format!("{label} (no quota left until {moment})"),
            None => format!("{label} (no quota left)"),
        },
        Some(quota) if quota.remaining_fraction < 1.0 => {
            let percent = (quota.remaining_fraction * 100.0).round().clamp(1.0, 99.0);
            format!("{label} ({percent:.0}% quota left)")
        }
        _ => label.to_owned(),
    }
}

fn codex_session_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{nanos:032x}{count:016x}")
}

static PUBLIC_CATALOG: tokio::sync::OnceCell<serde_json::Value> =
    tokio::sync::OnceCell::const_new();

fn provider_key(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Anthropic => "anthropic",
        ProviderId::OpenAi => "openai",
        ProviderId::Gemini => "google",
    }
}

fn is_chat_model(id: &str) -> bool {
    const NOISE: [&str; 12] = [
        "embedding",
        "image",
        "tts",
        "whisper",
        "transcribe",
        "realtime",
        "audio",
        "moderation",
        "dall-e",
        "sora",
        "veo",
        "live-",
    ];
    !NOISE.iter().any(|noise| id.contains(noise))
}

async fn public_models(provider: ProviderId) -> Vec<ModelInfo> {
    let name = match provider {
        ProviderId::Anthropic => "anthropic",
        ProviderId::OpenAi => "openai",
        ProviderId::Gemini => "gemini",
    };
    public_models_for(
        provider_key(provider),
        name,
        &built_in_name(name),
        group_for(name),
        &efforts_for(provider_key(provider)),
    )
    .await
}

async fn public_models_for(
    dev_key: &str,
    provider: &str,
    provider_name: &str,
    group: &str,
    efforts: &[String],
) -> Vec<ModelInfo> {
    let catalog = PUBLIC_CATALOG
        .get_or_init(|| async {
            let Some(client) = client() else {
                return serde_json::Value::Null;
            };
            match client
                .get("https://models.dev/api.json")
                .send()
                .await
            {
                Ok(response) if response.status().is_success() => read_json(response).await,
                Ok(response) => {
                    tracing::warn!(status = %response.status(), "the public catalog could not be read");
                    serde_json::Value::Null
                }
                Err(error) => {
                    tracing::warn!(error = %error.without_url(), "the public catalog could not be read");
                    serde_json::Value::Null
                }
            }
        })
        .await;
    let Some(models) = catalog
        .get(dev_key)
        .and_then(|entry| entry.get("models"))
        .and_then(serde_json::Value::as_object)
    else {
        return Vec::new();
    };
    models
        .iter()
        .filter(|(id, _)| is_chat_model(id))
        .map(|(id, entry)| {
            let free = public_free(entry);
            ModelInfo {
                provider: provider.to_owned(),
                provider_name: provider_name.to_owned(),
                group: group.to_owned(),
                family: family_of(id).to_owned(),
                id: id.clone(),
                label: entry
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(id)
                    .to_owned(),
                efforts: efforts.to_vec(),
                context_window: entry
                    .get("limit")
                    .and_then(|limit| limit.get("context"))
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|value| u32::try_from(value).ok()),
                max_output: entry
                    .get("limit")
                    .and_then(|limit| limit.get("output"))
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|value| u32::try_from(value).ok()),
                free,
                note: note_for(provider, free),
            }
        })
        .collect()
}

async fn fallback(provider: ProviderId) -> Vec<ModelInfo> {
    let models = public_models(provider).await;
    if models.is_empty() {
        defaults(provider)
    } else {
        models
    }
}

async fn read_json(response: reqwest::Response) -> serde_json::Value {
    let text = response.text().await.unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}
fn parse_list(
    body: &serde_json::Value,
    list: &str,
    id_key: &str,
    label_key: &str,
    provider: &str,
) -> Vec<ModelInfo> {
    body.get(list)
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = item.get(id_key)?.as_str()?.to_owned();
                    let label = item
                        .get(label_key)
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(&id)
                        .to_owned();
                    Some(ModelInfo {
                        provider: provider.to_owned(),
                        provider_name: built_in_name(provider),
                        group: group_for(provider).to_owned(),
                        family: family_of(&id).to_owned(),
                        id,
                        label,
                        efforts: efforts_for(provider),
                        context_window: None,
                        max_output: None,
                        free: false,
                        note: None,
                    })
                })
                .collect()
        })
}

fn has_credentials(state: &AppState, provider: ProviderId) -> bool {
    credential(state, provider, Mode::OAuth).is_some()
        || credential(state, provider, Mode::ApiKey).is_some()
        || env_key(provider).is_some()
}

fn compatible_specs(state: &AppState, settings: &Settings) -> Vec<ProviderSpec> {
    let mut specs = settings.custom_providers.clone();
    for spec in presets::ready() {
        if !specs.iter().any(|own| own.id == spec.id) {
            specs.push(spec);
        }
    }
    specs.retain(|spec| {
        providers::is_listed(settings, &spec.id, providers::key_source(state, spec))
    });
    specs
}

const CACHE_TTL: Duration = Duration::from_secs(600);

struct Cached {
    at: Instant,
    models: Vec<ModelInfo>,
}

static CACHE: OnceLock<Mutex<HashMap<String, Cached>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<String, Cached>> {
    CACHE.get_or_init(Mutex::default)
}

fn cached(provider: &str) -> Option<Vec<ModelInfo>> {
    let cache = cache().lock().ok()?;
    let entry = cache.get(provider)?;
    (entry.at.elapsed() < CACHE_TTL).then(|| entry.models.clone())
}

fn remember(provider: &str, models: &[ModelInfo]) {
    if let Ok(mut cache) = cache().lock() {
        cache.insert(
            provider.to_owned(),
            Cached {
                at: Instant::now(),
                models: models.to_vec(),
            },
        );
    }
}

pub fn output_limit(provider: &str, model: &str) -> Option<u32> {
    let cache = cache().lock().ok()?;
    let entry = cache.get(provider)?;
    if entry.at.elapsed() >= CACHE_TTL {
        return None;
    }
    entry
        .models
        .iter()
        .find(|listed| listed.id == model)?
        .max_output
}

pub fn invalidate(provider: &str) {
    if let Ok(mut cache) = cache().lock() {
        cache.remove(provider);
    }
}

fn compatible_efforts(spec: &ProviderSpec) -> Vec<String> {
    let scale: &[&str] = match spec.reasoning {
        ReasoningStyle::None => &["none"],
        _ => &["none", "low", "medium", "high"],
    };
    scale.iter().map(|value| (*value).to_owned()).collect()
}

async fn built_in_models(state: &AppState, id: ProviderId) -> Vec<ModelInfo> {
    let name = match id {
        ProviderId::Anthropic => "anthropic",
        ProviderId::OpenAi => "openai",
        ProviderId::Gemini => "gemini",
    };
    if let Some(models) = cached(name) {
        return models;
    }
    let models = match id {
        ProviderId::Anthropic => anthropic_models(state).await,
        ProviderId::OpenAi => openai_models(state).await,
        ProviderId::Gemini => gemini_models(state).await,
    };
    remember(name, &models);
    models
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
        efforts: if model.efforts.is_empty() {
            efforts.to_vec()
        } else {
            model.efforts
        },
        context_window: model.context_window.or(spec.context_window),
        max_output: model.max_output.or(spec.max_output),
    }
}

async fn compatible_models(state: &AppState, spec: &ProviderSpec) -> Vec<ModelInfo> {
    if let Some(models) = cached(&spec.id) {
        return models;
    }
    let stored = state
        .store()
        .get_compat(&spec.credential_key)
        .ok()
        .flatten();
    let key = match bh_compat::key_for(spec, stored.as_ref()) {
        KeyState::Usable(key) => Some(key),
        KeyState::NotNeeded => None,
        KeyState::Missing => spec
            .env_var
            .as_deref()
            .and_then(|name| std::env::var(name).ok())
            .map(|key| key.trim().to_owned())
            .filter(|key| !key.is_empty()),
        KeyState::WrongOrigin => {
            tracing::warn!(
                provider = %spec.id,
                "the stored key belongs to another host, so this provider has no models"
            );
            return Vec::new();
        }
    };
    let listed = bh_compat::list_models(spec, key.as_deref())
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(provider = %spec.id, error = %error, "the model list failed");
            Vec::new()
        });
    let group = group_name(spec.group);
    let efforts = compatible_efforts(spec);
    let mut models: Vec<ModelInfo> = listed
        .into_iter()
        .map(|model| listed_model_info(spec, &efforts, model))
        .collect();
    if models.is_empty()
        && let Some(dev_key) = &spec.models_dev_key
    {
        models = public_models_for(dev_key, &spec.id, &spec.name, group, &efforts).await;
    }
    if models.is_empty() {
        models = spec
            .fallback_models
            .iter()
            .map(|id| ModelInfo {
                provider: spec.id.clone(),
                provider_name: spec.name.clone(),
                group: group.to_owned(),
                family: family_of(id).to_owned(),
                id: id.clone(),
                label: id.clone(),
                efforts: efforts.clone(),
                context_window: spec.context_window,
                max_output: spec.max_output,
                free: false,
                note: None,
            })
            .collect();
    }
    remember(&spec.id, &models);
    models
}

#[tauri::command]
pub async fn models_list(state: State<'_, AppState>) -> Result<Vec<ModelInfo>, ErrorEnvelope> {
    let state = state.inner();
    let settings = state.settings();
    let mut models = Vec::new();
    for id in [
        ProviderId::Anthropic,
        ProviderId::OpenAi,
        ProviderId::Gemini,
    ] {
        if has_credentials(state, id) {
            models.extend(built_in_models(state, id).await);
        }
    }
    models.extend(antigravity_models().await);
    for spec in compatible_specs(state, &settings) {
        models.extend(compatible_models(state, &spec).await);
    }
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
        antigravity = count(providers::ANTIGRAVITY),
        compatible,
        "model list ready"
    );
    Ok(models)
}

#[tauri::command]
pub fn project_pick(state: State<'_, AppState>) -> Result<Vec<ProjectEntry>, ErrorEnvelope> {
    let Some(directory) = rfd::FileDialog::new()
        .set_title("Choose a project folder")
        .pick_folder()
    else {
        return Ok(state.settings().projects);
    };
    let path = directory.display().to_string();
    let name = directory
        .file_name()
        .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
    let mut settings = state.settings();
    if !settings.projects.iter().any(|project| project.path == path) {
        settings.projects.push(ProjectEntry {
            id: path.clone(),
            name,
            path: path.clone(),
        });
    }
    settings.active_project = Some(path);
    state.replace_settings(settings)?;
    Ok(state.settings().projects)
}

#[tauri::command]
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

#[tauri::command]
pub fn projects_list(state: State<'_, AppState>) -> Vec<ProjectEntry> {
    state.settings().projects
}

#[cfg(test)]
mod tests {
    use bh_types::{AuthStyle, ModelSource, Protocol, ProviderGroup, ProviderSpec, ReasoningStyle};

    use bh_compat::{ListedModel, family_of, presets};

    use super::{
        ModelInfo, cached, compatible_efforts, group_for, group_name, invalidate,
        listed_model_info, public_free, remember,
    };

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
        let go_free = listed_model_info(&go, &efforts, listed("beam-free", true));
        assert_eq!(go_free.provider, "opencode-go");
        assert_eq!(go_free.provider_name, "OpenCode Go");
        assert!(go_free.free);
        assert_eq!(go_free.note, None);
    }

    #[test]
    fn built_in_models_are_named_after_their_provider() {
        let listed = super::parse_list(
            &serde_json::json!({ "data": [{ "id": "claude-opus-5-5" }] }),
            "data",
            "id",
            "display_name",
            "anthropic",
        );
        assert_eq!(listed[0].provider_name, "Anthropic");
        assert_eq!(
            super::defaults(bh_auth::ProviderId::Gemini)[0].provider_name,
            "Google"
        );
        assert_eq!(super::built_in_name("antigravity"), "Antigravity");
    }

    #[test]
    fn a_public_catalog_entry_is_free_only_when_both_prices_are_zero() {
        assert!(public_free(
            &serde_json::json!({ "cost": { "input": 0, "output": 0 } })
        ));
        assert!(!public_free(
            &serde_json::json!({ "cost": { "input": 0, "output": 1.5 } })
        ));
        assert!(!public_free(&serde_json::json!({ "name": "no cost" })));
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
            fallback_models: Vec::new(),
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
    fn a_list_is_cached_and_dropped_when_the_credential_changes() {
        let provider = "cache-test-provider";
        invalidate(provider);
        assert!(cached(provider).is_none());
        let models = vec![model(provider, "gateway", "a-model")];
        remember(provider, &models);
        assert_eq!(cached(provider), Some(models));
        invalidate(provider);
        assert!(cached(provider).is_none());
    }

    #[test]
    fn the_output_limit_of_a_listed_model_is_read_back() {
        let provider = "limit-test-provider";
        invalidate(provider);
        let mut listed = model(provider, "gateway", "glm-5.3");
        listed.max_output = Some(131_072);
        remember(provider, &[listed]);
        assert_eq!(super::output_limit(provider, "glm-5.3"), Some(131_072));
        assert_eq!(super::output_limit(provider, "missing"), None);
        assert_eq!(super::output_limit("nothing-here", "glm-5.3"), None);
        invalidate(provider);
        assert_eq!(super::output_limit(provider, "glm-5.3"), None);
    }

    #[test]
    fn a_compatible_provider_without_reasoning_offers_one_effort() {
        assert_eq!(compatible_efforts(&spec(ReasoningStyle::None)), ["none"]);
        let reasoning = compatible_efforts(&spec(ReasoningStyle::EffortField("effort".to_owned())));
        assert_eq!(reasoning, ["none", "low", "medium", "high"]);
    }
}
