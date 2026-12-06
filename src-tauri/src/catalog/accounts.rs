use std::{collections::HashSet, sync::Arc, time::Duration};

use bh_antigravity::Quota;
use bh_auth::{AuthError, AuthErrorKind, Credential, ProviderId, Refresher, TokenVault, Tokens};
use bh_provider::RetryPolicy;
use reqwest::{Client, RequestBuilder, Url};
use serde_json::Value;

use super::{
    ModelInfo, built_in_model,
    fetch::{self, ListError},
    public::{self, PublicCatalog},
    quota,
    registry::Failure,
};
use crate::providers::{self, Access};

const BODY_LIMIT: usize = 8 * 1024 * 1024;
const PUBLIC_PATIENCE: Duration = Duration::from_secs(2);
const REVOKED_NOTICE: &str = "Using your saved API key because the sign-in was revoked.";
const MAX_PAGES: usize = 20;
const LOAD_CODE_ASSIST: &str = r#"{"metadata":{"pluginType":"GEMINI"}}"#;
const GEMINI_NOISE: [&str; 6] = ["embedding", "imagen", "tts", "veo", "lyria", "live"];
const OPENAI_NOISE: [&str; 11] = [
    "embedding",
    "image",
    "tts",
    "audio",
    "realtime",
    "moderation",
    "transcribe",
    "whisper",
    "dall-e",
    "sora",
    "search",
];

pub struct Sources {
    pub anthropic: String,
    pub openai: String,
    pub chatgpt: String,
    pub gemini: String,
    pub cloud_code: String,
    pub retry: RetryPolicy,
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            anthropic: bh_anthropic::ANTHROPIC_API_URL.to_owned(),
            openai: "https://api.openai.com".to_owned(),
            chatgpt: "https://chatgpt.com".to_owned(),
            gemini: bh_gemini::API_BASE_URL.to_owned(),
            cloud_code: bh_gemini::CLOUD_CODE_BASE_URL.to_owned(),
            retry: RetryPolicy {
                base_delay: Duration::from_millis(500),
                max_delay: Duration::from_secs(2),
                max_attempts: 3,
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub id: String,
    pub label: Option<String>,
    pub context_window: Option<u32>,
    pub max_output: Option<u32>,
    pub efforts: Option<Vec<String>>,
}

impl Listed {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            label: None,
            context_window: None,
            max_output: None,
            efforts: None,
        }
    }
}

#[derive(Debug)]
pub struct AccountList {
    pub models: Vec<ModelInfo>,
    pub credential: Credential,
    pub notice: Option<&'static str>,
}

struct Page {
    models: Vec<Listed>,
    next: Option<String>,
}

pub struct Accounts {
    sources: Sources,
    public: PublicCatalog,
}

impl Accounts {
    pub fn new(sources: Sources, public: PublicCatalog) -> Self {
        Self { sources, public }
    }

    pub async fn public(&self) -> Option<Arc<Value>> {
        self.public.get(PUBLIC_PATIENCE).await
    }

    pub fn retry(&self) -> &RetryPolicy {
        &self.sources.retry
    }

    pub async fn models(
        &self,
        refresher: &Refresher,
        vault: &dyn TokenVault,
        provider: ProviderId,
        api_key: Option<String>,
    ) -> Result<AccountList, Failure> {
        let name = display_name(provider);
        let granted = providers::access(refresher, vault, provider, api_key)
            .await
            .map_err(|error| auth_failure(name, error))?
            .ok_or_else(|| {
                Failure::NeedsLogin(format!("Sign in to {name} or add an API key in Settings."))
            })?;
        let notice = granted.sign_in_revoked.then_some(REVOKED_NOTICE);
        let (models, access) = match (self.list(provider, &granted.access).await, granted.access) {
            (Err(ListError::Rejected { .. }), Access::OAuth(rejected)) => {
                tracing::info!(
                    provider = providers::built_in_key(provider),
                    "the sign-in was refused, renewing it once"
                );
                let renewed = refresher
                    .renew(vault, provider, &rejected)
                    .await
                    .map_err(|error| auth_failure(name, error))?;
                let access = Access::OAuth(renewed);
                let models = self
                    .list(provider, &access)
                    .await
                    .map_err(|error| list_failure(name, error, &access))?;
                (models, access)
            }
            (outcome, access) => (
                outcome.map_err(|error| list_failure(name, error, &access))?,
                access,
            ),
        };
        let credential = match access {
            Access::OAuth(tokens) => Credential::OAuth(tokens),
            Access::ApiKey(key) => Credential::ApiKey(key),
        };
        Ok(AccountList {
            models,
            credential,
            notice,
        })
    }

    async fn list(
        &self,
        provider: ProviderId,
        access: &Access,
    ) -> Result<Vec<ModelInfo>, ListError> {
        self.public.warm();
        let listed = self.listed(provider, access).await?;
        let catalog = self.public.get(PUBLIC_PATIENCE).await;
        let key = providers::built_in_key(provider);
        let mut seen = HashSet::new();
        let mut models: Vec<ModelInfo> = listed
            .into_iter()
            .filter(|listed| seen.insert(listed.id.clone()))
            .map(|listed| built_in_model(key, listed))
            .collect();
        if let Some(catalog) = catalog {
            let dev_key = models_dev_key(provider);
            if lists_retired_models(provider, access) {
                public::drop_deprecated(&mut models, &catalog, dev_key);
            }
            public::enrich(&mut models, &catalog, dev_key);
        }
        Ok(models)
    }

    async fn listed(
        &self,
        provider: ProviderId,
        access: &Access,
    ) -> Result<Vec<Listed>, ListError> {
        match (provider, access) {
            (ProviderId::Anthropic, access) => self.anthropic(access).await,
            (ProviderId::OpenAi, Access::ApiKey(key)) => self.openai(key).await,
            (ProviderId::OpenAi, Access::OAuth(tokens)) => self.chatgpt(tokens).await,
            (ProviderId::Gemini, Access::ApiKey(key)) => self.gemini(key).await,
            (ProviderId::Gemini, Access::OAuth(tokens)) => self.cloud_code(tokens).await,
        }
    }

    async fn anthropic(&self, access: &Access) -> Result<Vec<Listed>, ListError> {
        let client = fetch::client(&self.sources.anthropic)?;
        let mut models = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut query = vec![("limit", "1000")];
            if let Some(after) = after.as_deref() {
                query.push(("after_id", after));
            }
            let url = fetch::endpoint(&self.sources.anthropic, "/v1/models", &query)?;
            let body = fetch::json("anthropic", &self.sources.retry, BODY_LIMIT, || {
                anthropic_request(&client, url.clone(), access)
            })
            .await?;
            let page = anthropic_page(&body)?;
            models.extend(page.models);
            match page.next {
                Some(next) if after.as_deref() != Some(next.as_str()) => after = Some(next),
                _ => return Ok(models),
            }
        }
        tracing::warn!("the anthropic model list has more pages than are read");
        Ok(models)
    }

    async fn openai(&self, key: &str) -> Result<Vec<Listed>, ListError> {
        let client = fetch::client(&self.sources.openai)?;
        let url = fetch::endpoint(&self.sources.openai, "/v1/models", &[])?;
        let body = fetch::json("openai", &self.sources.retry, BODY_LIMIT, || {
            fetch::bearer(client.get(url.clone()), key)
        })
        .await?;
        openai_models(&body)
    }

    async fn chatgpt(&self, tokens: &Tokens) -> Result<Vec<Listed>, ListError> {
        let account = tokens
            .account_id
            .as_deref()
            .ok_or(ListError::SignInIncomplete)?;
        let client = fetch::client(&self.sources.chatgpt)?;
        let url = fetch::endpoint(
            &self.sources.chatgpt,
            "/backend-api/codex/models",
            &[("client_version", codex_client_version())],
        )?;
        let body = fetch::json("openai", &self.sources.retry, BODY_LIMIT, || {
            let request = fetch::bearer(client.get(url.clone()), &tokens.access)?;
            Ok(fetch::secret(request, "chatgpt-account-id", account)?
                .header("originator", "codex_cli_rs")
                .header("user-agent", bh_openai::CHATGPT_USER_AGENT)
                .header("session_id", codex_session_id()))
        })
        .await?;
        chatgpt_models(&body)
    }

    async fn gemini(&self, key: &str) -> Result<Vec<Listed>, ListError> {
        let client = fetch::client(&self.sources.gemini)?;
        let mut models = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut query = vec![("pageSize", "1000")];
            if let Some(token) = token.as_deref() {
                query.push(("pageToken", token));
            }
            let url = fetch::endpoint(&self.sources.gemini, "/v1beta/models", &query)?;
            let body = fetch::json("gemini", &self.sources.retry, BODY_LIMIT, || {
                fetch::secret(client.get(url.clone()), "x-goog-api-key", key)
            })
            .await?;
            let page = gemini_page(&body)?;
            models.extend(page.models);
            match page.next {
                Some(next) if token.as_deref() != Some(next.as_str()) => token = Some(next),
                _ => return Ok(models),
            }
        }
        tracing::warn!("the gemini model list has more pages than are read");
        Ok(models)
    }

    async fn cloud_code(&self, tokens: &Tokens) -> Result<Vec<Listed>, ListError> {
        let base = &self.sources.cloud_code;
        let client = fetch::client(base)?;
        let post = |url: &Url, body: String| -> Result<RequestBuilder, ListError> {
            Ok(fetch::bearer(client.post(url.clone()), &tokens.access)?
                .header("content-type", "application/json")
                .body(body))
        };
        let load = fetch::endpoint(base, "/v1internal:loadCodeAssist", &[])?;
        let project = match fetch::json("gemini", &self.sources.retry, BODY_LIMIT, || {
            post(&load, LOAD_CODE_ASSIST.to_owned())
        })
        .await
        {
            Ok(body) => cloud_code_project(&body),
            Err(error @ ListError::Rejected { .. }) => return Err(error),
            Err(error) => {
                tracing::info!(?error, "code assist named no project, listing without one");
                None
            }
        };
        let request = project.map_or_else(
            || "{}".to_owned(),
            |project| serde_json::json!({ "project": project }).to_string(),
        );
        let available = fetch::endpoint(base, "/v1internal:fetchAvailableModels", &[])?;
        let body = fetch::json("gemini", &self.sources.retry, BODY_LIMIT, || {
            post(&available, request.clone())
        })
        .await?;
        cloud_code_models(&body, &quota::utc_today())
    }
}

fn display_name(provider: ProviderId) -> &'static str {
    providers::built_in_name(providers::built_in_key(provider)).unwrap_or("The provider")
}

fn models_dev_key(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Anthropic => "anthropic",
        ProviderId::OpenAi => "openai",
        ProviderId::Gemini => "google",
    }
}

fn lists_retired_models(provider: ProviderId, access: &Access) -> bool {
    matches!(
        (provider, access),
        (ProviderId::OpenAi | ProviderId::Gemini, Access::ApiKey(_))
    )
}

fn auth_failure(name: &str, error: AuthError) -> Failure {
    match error.kind {
        AuthErrorKind::Network | AuthErrorKind::Timeout => Failure::Failed(format!(
            "The {name} sign-in could not be refreshed right now. Try again."
        )),
        AuthErrorKind::Store => {
            Failure::Failed(format!("The saved {name} credential could not be read."))
        }
        AuthErrorKind::Revoked
        | AuthErrorKind::Configuration
        | AuthErrorKind::StateMismatch
        | AuthErrorKind::Provider => Failure::NeedsLogin(error.message),
    }
}

fn list_failure(name: &str, error: ListError, access: &Access) -> Failure {
    match error {
        ListError::Rejected { status } => match access {
            Access::OAuth(_) => Failure::NeedsLogin(format!(
                "{name} did not accept the sign-in (status {status}). Sign in again."
            )),
            Access::ApiKey(_) => Failure::Failed(format!(
                "{name} did not accept the API key (status {status}). Check the key in Settings."
            )),
        },
        ListError::Unavailable {
            status: Some(status),
        } => Failure::Failed(format!(
            "{name} could not list models right now (status {status})."
        )),
        ListError::Unavailable { status: None } => {
            Failure::Failed(format!("{name} could not be reached to list models."))
        }
        ListError::Refused { status } => Failure::Failed(format!(
            "{name} refused the model list request (status {status})."
        )),
        ListError::Unreadable => Failure::Failed(format!(
            "{name} answered the model list request in an unexpected form."
        )),
        ListError::Credential => Failure::Failed(format!(
            "The saved {name} credential cannot be sent. Save it again."
        )),
        ListError::SignInIncomplete => Failure::NeedsLogin(format!(
            "The {name} sign-in did not include an account id. Sign in again."
        )),
        ListError::BadAddress => {
            Failure::Failed(format!("The {name} model list address is not valid."))
        }
    }
}

fn anthropic_request(
    client: &Client,
    url: Url,
    access: &Access,
) -> Result<RequestBuilder, ListError> {
    let request = client
        .get(url)
        .header("anthropic-version", bh_anthropic::ANTHROPIC_VERSION);
    match access {
        Access::OAuth(_) => Err(ListError::Credential),
        Access::ApiKey(key) => fetch::secret(request, "x-api-key", key),
    }
}

fn codex_client_version() -> &'static str {
    bh_openai::CHATGPT_USER_AGENT
        .rsplit('/')
        .next()
        .unwrap_or(bh_openai::CHATGPT_USER_AGENT)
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

fn items<'body>(body: &'body Value, key: &str) -> Result<&'body Vec<Value>, ListError> {
    body.get(key)
        .and_then(Value::as_array)
        .ok_or(ListError::Unreadable)
}

fn text<'item>(item: &'item Value, key: &str) -> Option<&'item str> {
    item.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

fn with_none(mut levels: Vec<String>) -> Option<Vec<String>> {
    if levels.is_empty() {
        return None;
    }
    if !levels.iter().any(|level| level == "none") {
        levels.insert(0, "none".to_owned());
    }
    Some(levels)
}

fn level_names(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .filter_map(|item| {
            item.as_str().or_else(|| {
                ["effort", "level", "name"]
                    .iter()
                    .find_map(|key| text(item, key))
            })
        })
        .map(str::to_owned)
        .collect()
}

fn only_none() -> Vec<String> {
    vec!["none".to_owned()]
}

fn anthropic_efforts(capability: Option<&Value>) -> Option<Vec<String>> {
    match capability? {
        Value::Array(levels) => with_none(level_names(levels)),
        Value::Bool(false) => Some(only_none()),
        Value::Object(fields) => {
            if fields.get("supported") == Some(&Value::Bool(false)) {
                return Some(only_none());
            }
            ["levels", "values", "supported_levels"]
                .iter()
                .find_map(|key| fields.get(*key).and_then(Value::as_array))
                .and_then(|levels| with_none(level_names(levels)))
        }
        _ => None,
    }
}

fn thinking_efforts(thinking: Option<bool>) -> Option<Vec<String>> {
    (thinking == Some(false)).then(only_none)
}

fn anthropic_page(body: &Value) -> Result<Page, ListError> {
    let data = items(body, "data")?;
    let models = data
        .iter()
        .filter(|item| text(item, "lifecycle").is_none_or(|lifecycle| lifecycle == "active"))
        .filter_map(|item| {
            let mut listed = Listed::new(text(item, "id")?);
            listed.label = text(item, "display_name").map(str::to_owned);
            listed.context_window = fetch::number(item, "max_input_tokens");
            listed.max_output = fetch::number(item, "max_tokens");
            listed.efforts =
                anthropic_efforts(item.get("capabilities").and_then(|caps| caps.get("effort")));
            Some(listed)
        })
        .collect();
    let has_more = body.get("has_more").and_then(Value::as_bool) == Some(true);
    let next = has_more
        .then(|| {
            text(body, "last_id")
                .or_else(|| data.last().and_then(|item| text(item, "id")))
                .map(str::to_owned)
        })
        .flatten();
    Ok(Page { models, next })
}

fn is_openai_chat(id: &str) -> bool {
    let family = id.starts_with("gpt-")
        || id.starts_with("codex")
        || id
            .strip_prefix('o')
            .and_then(|rest| rest.chars().next())
            .is_some_and(|first| first.is_ascii_digit());
    family && !OPENAI_NOISE.iter().any(|noise| id.contains(noise))
}

fn openai_models(body: &Value) -> Result<Vec<Listed>, ListError> {
    Ok(items(body, "data")?
        .iter()
        .filter(|item| item.get("shutdown_date").is_none_or(Value::is_null))
        .filter_map(|item| text(item, "id"))
        .filter(|id| is_openai_chat(id))
        .map(Listed::new)
        .collect())
}

fn chatgpt_models(body: &Value) -> Result<Vec<Listed>, ListError> {
    let mut listed: Vec<(i64, Listed)> = items(body, "models")?
        .iter()
        .filter(|item| text(item, "visibility") == Some("list"))
        .filter_map(|item| {
            let mut listed = Listed::new(text(item, "slug")?);
            listed.label = text(item, "display_name").map(str::to_owned);
            listed.context_window = fetch::number(item, "context_window");
            listed.efforts = item
                .get("supported_reasoning_levels")
                .and_then(Value::as_array)
                .and_then(|levels| with_none(level_names(levels)));
            let priority = item
                .get("priority")
                .and_then(Value::as_i64)
                .unwrap_or(i64::MAX);
            Some((priority, listed))
        })
        .collect();
    listed.sort_by_key(|(priority, _)| *priority);
    Ok(listed.into_iter().map(|(_, listed)| listed).collect())
}

fn is_gemini_chat(id: &str) -> bool {
    !GEMINI_NOISE.iter().any(|noise| id.contains(noise))
}

fn gemini_page(body: &Value) -> Result<Page, ListError> {
    let models = items(body, "models")?
        .iter()
        .filter(|item| {
            item.get("supportedGenerationMethods")
                .and_then(Value::as_array)
                .is_some_and(|methods| {
                    methods.iter().any(|method| {
                        matches!(
                            method.as_str(),
                            Some("generateContent" | "streamGenerateContent")
                        )
                    })
                })
        })
        .filter_map(|item| {
            let name = text(item, "name")?;
            let id = name.strip_prefix("models/").unwrap_or(name);
            if !is_gemini_chat(id) {
                return None;
            }
            let mut listed = Listed::new(id);
            listed.label = text(item, "displayName").map(str::to_owned);
            listed.context_window = fetch::number(item, "inputTokenLimit");
            listed.max_output = fetch::number(item, "outputTokenLimit");
            listed.efforts = thinking_efforts(item.get("thinking").and_then(Value::as_bool));
            Some(listed)
        })
        .collect();
    let next = text(body, "nextPageToken").map(str::to_owned);
    Ok(Page { models, next })
}

fn cloud_code_project(body: &Value) -> Option<String> {
    let project = body.get("cloudaicompanionProject")?;
    project
        .as_str()
        .or_else(|| text(project, "id"))
        .filter(|project| !project.is_empty())
        .map(str::to_owned)
}

fn cloud_code_models(body: &Value, today: &str) -> Result<Vec<Listed>, ListError> {
    let models = body
        .get("models")
        .and_then(Value::as_object)
        .ok_or(ListError::Unreadable)?;
    Ok(models
        .iter()
        .filter(|(id, entry)| {
            id.starts_with("gemini-")
                && is_gemini_chat(id)
                && entry.get("disabled").and_then(Value::as_bool) != Some(true)
        })
        .map(|(id, entry)| {
            let quota = entry.get("quotaInfo").and_then(|info| {
                Some(Quota {
                    remaining_fraction: info.get("remainingFraction")?.as_f64()?,
                    reset_time: text(info, "resetTime").map(str::to_owned),
                })
            });
            let label = text(entry, "displayName").unwrap_or(id);
            let mut listed = Listed::new(id);
            listed.label = Some(quota::quota_label(label, quota.as_ref(), today));
            listed.context_window = fetch::number(entry, "maxTokens");
            listed.max_output = fetch::number(entry, "maxOutputTokens");
            listed.efforts =
                thinking_efforts(entry.get("supportsThinking").and_then(Value::as_bool));
            listed
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use bh_auth::{AuthError, Credential, ProviderId, Refresher, TokenVault, Tokens};
    use bh_provider::RetryPolicy;
    use serde_json::{Value, json};

    use super::{
        Accounts, Listed, Sources, anthropic_page, chatgpt_models, cloud_code_models, gemini_page,
        openai_models,
    };
    use crate::catalog::{
        fetch::ListError,
        public::PublicCatalog,
        registry::Failure,
        test_server::{Reply, Request, serve},
    };

    struct MemoryVault(Mutex<Option<Tokens>>);

    impl TokenVault for MemoryVault {
        fn load(&self, _provider: ProviderId) -> Result<Option<Tokens>, AuthError> {
            Ok(self.0.lock().unwrap().clone())
        }

        fn save(&self, _provider: ProviderId, tokens: &Tokens) -> Result<(), AuthError> {
            *self.0.lock().unwrap() = Some(tokens.clone());
            Ok(())
        }

        fn delete(&self, _provider: ProviderId) -> Result<(), AuthError> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn signed_in(access: &str, expires_in: i64) -> MemoryVault {
        MemoryVault(Mutex::new(Some(Tokens {
            access: access.to_owned(),
            refresh: Some("refresh-1".to_owned()),
            expires_at: now().saturating_add_signed(expires_in),
            account_label: None,
            account_id: Some("account-1".to_owned()),
        })))
    }

    fn accounts(base: &str) -> Accounts {
        Accounts::new(
            Sources {
                anthropic: base.to_owned(),
                openai: base.to_owned(),
                chatgpt: base.to_owned(),
                gemini: base.to_owned(),
                cloud_code: base.to_owned(),
                retry: RetryPolicy {
                    base_delay: Duration::from_millis(1),
                    max_delay: Duration::from_millis(5),
                    max_attempts: 3,
                },
            },
            PublicCatalog::new(format!("{base}/api.json")),
        )
    }

    fn renewed_token() -> Reply {
        Reply::json(
            200,
            &json!({ "access_token": "access-2", "refresh_token": "refresh-2", "expires_in": 3600 }),
        )
    }

    fn claude_list() -> Reply {
        Reply::json(
            200,
            &json!({ "data": [{ "id": "claude-opus-5-5", "display_name": "Claude Opus 5.5" }], "has_more": false }),
        )
    }

    fn gpt_list() -> Reply {
        Reply::json(
            200,
            &json!({
                "models": [{ "slug": "gpt-5", "visibility": "list" }],
                "data": [{ "id": "gpt-5" }]
            }),
        )
    }

    fn no_public_catalog(request: &Request) -> Option<Reply> {
        (request.path() == "/api.json").then(|| Reply::json(404, &json!({})))
    }

    fn ids(models: &[crate::catalog::ModelInfo]) -> Vec<&str> {
        models.iter().map(|model| model.id.as_str()).collect()
    }

    #[tokio::test]
    async fn an_expired_sign_in_is_refreshed_before_the_list_is_read() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| match request.path() {
                "/token" => renewed_token(),
                "/backend-api/codex/models"
                    if request.header("authorization") == Some("Bearer access-2") =>
                {
                    gpt_list()
                }
                _ => Reply::json(401, &json!({})),
            })
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = signed_in("access-1", -30);
        let models = accounts(&server.base)
            .models(&refresher, &vault, ProviderId::OpenAi, None)
            .await
            .expect("the list arrives after a refresh")
            .models;
        assert_eq!(ids(&models), ["gpt-5"]);
        assert_eq!(server.hits_on("/token"), 1);
        assert_eq!(server.hits_on("/backend-api/codex/models"), 1);
        assert_eq!(vault.0.lock().unwrap().as_ref().unwrap().access, "access-2");
    }

    #[tokio::test]
    async fn a_refused_sign_in_is_renewed_once_and_the_list_is_read_again() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| match request.path() {
                "/token" => renewed_token(),
                "/backend-api/codex/models"
                    if request.header("authorization") == Some("Bearer access-2") =>
                {
                    gpt_list()
                }
                _ => Reply::json(401, &json!({})),
            })
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = signed_in("access-1", 3_600);
        let models = accounts(&server.base)
            .models(&refresher, &vault, ProviderId::OpenAi, None)
            .await
            .expect("the list arrives after one renewal")
            .models;
        assert_eq!(ids(&models), ["gpt-5"]);
        assert_eq!(server.hits_on("/token"), 1);
        assert_eq!(server.hits_on("/backend-api/codex/models"), 2);
    }

    #[tokio::test]
    async fn a_refused_renewal_after_a_401_lists_with_the_api_key_next_time() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| match request.path() {
                "/token" => Reply::json(400, &json!({ "error": "invalid_grant" })),
                "/v1/models" if request.header("authorization") == Some("Bearer sk-ant-1") => {
                    gpt_list()
                }
                _ => Reply::json(401, &json!({})),
            })
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = signed_in("access-1", 3_600);
        let accounts = accounts(&server.base);
        let failure = accounts
            .models(&refresher, &vault, ProviderId::OpenAi, None)
            .await
            .unwrap_err();
        assert!(matches!(failure, Failure::NeedsLogin(_)));
        assert!(refresher.is_revoked(ProviderId::OpenAi));
        let listed = accounts
            .models(
                &refresher,
                &vault,
                ProviderId::OpenAi,
                Some("sk-ant-1".to_owned()),
            )
            .await
            .expect("the api key lists the models");
        assert_eq!(listed.credential, Credential::ApiKey("sk-ant-1".to_owned()));
        assert!(listed.notice.is_some());
        assert!(refresher.is_revoked(ProviderId::OpenAi));
        assert_eq!(server.hits_on("/token"), 1);
        assert_eq!(server.hits_on("/backend-api/codex/models"), 1);
        assert_eq!(server.hits_on("/v1/models"), 1);
    }

    #[tokio::test]
    async fn a_sign_in_that_stays_refused_asks_for_a_new_login() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| match request.path() {
                "/token" => renewed_token(),
                _ => Reply::json(401, &json!({})),
            })
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = signed_in("access-1", 3_600);
        let failure = accounts(&server.base)
            .models(&refresher, &vault, ProviderId::OpenAi, None)
            .await
            .unwrap_err();
        assert!(matches!(failure, Failure::NeedsLogin(_)));
        assert_eq!(server.hits_on("/token"), 1);
        assert_eq!(server.hits_on("/backend-api/codex/models"), 2);
    }

    #[tokio::test]
    async fn a_revoked_refresh_token_asks_for_a_new_login_without_listing() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| match request.path() {
                "/token" => Reply::json(400, &json!({ "error": "invalid_grant" })),
                _ => claude_list(),
            })
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = signed_in("access-1", -30);
        let failure = accounts(&server.base)
            .models(&refresher, &vault, ProviderId::OpenAi, None)
            .await
            .unwrap_err();
        let Failure::NeedsLogin(message) = failure else {
            panic!("a revoked sign-in needs a new login");
        };
        assert!(message.contains("Sign in again"));
        assert!(!message.contains("refresh-1"));
        assert_eq!(server.hits_on("/backend-api/codex/models"), 0);
    }

    #[tokio::test]
    async fn a_revoked_sign_in_lists_with_the_api_key_when_one_is_saved() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| match request.path() {
                "/token" => Reply::json(401, &json!({ "error": "invalid_grant" })),
                "/v1/models" if request.header("x-api-key") == Some("sk-ant-1") => claude_list(),
                _ => Reply::json(401, &json!({})),
            })
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = signed_in("access-1", -30);
        let models = accounts(&server.base)
            .models(
                &refresher,
                &vault,
                ProviderId::Anthropic,
                Some("sk-ant-1".to_owned()),
            )
            .await
            .expect("the api key lists the models")
            .models;
        assert_eq!(ids(&models), ["claude-opus-5-5"]);
    }

    #[tokio::test]
    async fn a_refused_api_key_is_reported_without_a_renewal() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| Reply::json(401, &json!({})))
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = MemoryVault(Mutex::new(None));
        let failure = accounts(&server.base)
            .models(
                &refresher,
                &vault,
                ProviderId::OpenAi,
                Some("sk-test-key".to_owned()),
            )
            .await
            .unwrap_err();
        let Failure::Failed(message) = failure else {
            panic!("a refused key is an error, not a sign-in");
        };
        assert!(message.contains("API key"));
        assert!(!message.contains("sk-test-key"));
        assert_eq!(server.hits_on("/token"), 0);
        assert_eq!(server.hits_on("/v1/models"), 1);
    }

    #[tokio::test]
    async fn a_passing_outage_is_retried_a_bounded_number_of_times() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| Reply::json(503, &json!({})))
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = MemoryVault(Mutex::new(None));
        let failure = accounts(&server.base)
            .models(
                &refresher,
                &vault,
                ProviderId::Anthropic,
                Some("sk-ant-1".to_owned()),
            )
            .await
            .unwrap_err();
        let Failure::Failed(message) = failure else {
            panic!("an outage is an error");
        };
        assert!(message.contains("503"));
        assert!(!message.contains("http"));
        assert_eq!(server.hits_on("/v1/models"), 3);
    }

    #[tokio::test]
    async fn a_rate_limit_is_waited_out_and_the_list_arrives() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let server = serve(move |request| {
            no_public_catalog(request).unwrap_or_else(|| {
                if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                    Reply::json(429, &json!({}))
                } else {
                    claude_list()
                }
            })
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = MemoryVault(Mutex::new(None));
        let models = accounts(&server.base)
            .models(
                &refresher,
                &vault,
                ProviderId::Anthropic,
                Some("sk-ant-1".to_owned()),
            )
            .await
            .expect("the second attempt lists the models")
            .models;
        assert_eq!(ids(&models), ["claude-opus-5-5"]);
        assert_eq!(server.hits_on("/v1/models"), 2);
    }

    fn public_catalog() -> Reply {
        Reply::json(
            200,
            &json!({
                "anthropic": { "models": {
                    "claude-opus-5-5": { "name": "Claude Opus 5.5", "limit": { "context": 1_000_000, "output": 128_000 } },
                    "claude-2-1": { "name": "Claude 2.1", "status": "deprecated" },
                    "claude-haiku-4-5": { "name": "Claude Haiku 4.5" },
                    "claude-sonnet-5-5": { "name": "Claude Sonnet 5.5" }
                } },
                "openai": { "models": {
                    "gpt-5.5": { "name": "GPT-5.5", "limit": { "context": 400_000, "output": 128_000 } },
                    "gpt-4-turbo": { "name": "GPT-4 Turbo", "status": "deprecated" },
                    "gpt-5.5-codex": { "name": "GPT-5.5 Codex", "status": "deprecated" }
                } },
                "google": { "models": {
                    "gemini-3-pro": { "name": "Gemini 3 Pro" },
                    "gemini-1.5-pro": { "name": "Gemini 1.5 Pro", "status": "deprecated" }
                } }
            }),
        )
    }

    #[tokio::test]
    async fn an_empty_account_list_stays_empty_whatever_the_public_catalog_holds() {
        let server = serve(|request| match request.path() {
            "/api.json" => public_catalog(),
            _ => Reply::json(200, &json!({ "data": [], "has_more": false })),
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = MemoryVault(Mutex::new(None));
        let models = accounts(&server.base)
            .models(
                &refresher,
                &vault,
                ProviderId::Anthropic,
                Some("sk-ant-1".to_owned()),
            )
            .await
            .expect("an empty list is a valid answer")
            .models;
        assert_eq!(models, Vec::<crate::catalog::ModelInfo>::new());
    }

    #[tokio::test]
    async fn the_public_catalog_names_and_limits_anthropic_models_but_never_adds_or_retires() {
        let server = serve(|request| match request.path() {
            "/api.json" => public_catalog(),
            _ => Reply::json(
                200,
                &json!({ "data": [
                    { "id": "claude-opus-5-5" },
                    { "id": "claude-2-1", "display_name": "Claude 2.1" },
                    { "id": "claude-private-preview", "display_name": "Private Preview", "max_tokens": 32_000 }
                ], "has_more": false }),
            ),
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = MemoryVault(Mutex::new(None));
        let models = accounts(&server.base)
            .models(
                &refresher,
                &vault,
                ProviderId::Anthropic,
                Some("sk-ant-1".to_owned()),
            )
            .await
            .unwrap()
            .models;
        assert_eq!(
            ids(&models),
            ["claude-opus-5-5", "claude-2-1", "claude-private-preview"]
        );
        assert_eq!(models[0].label, "Claude Opus 5.5");
        assert_eq!(models[0].context_window, Some(1_000_000));
        assert_eq!(models[0].max_output, Some(128_000));
        assert_eq!(models[2].label, "Private Preview");
        assert_eq!(models[2].max_output, Some(32_000));
    }

    #[tokio::test]
    async fn an_openai_key_lists_its_chat_models_without_retired_ones() {
        let server = serve(|request| match request.path() {
            "/api.json" => public_catalog(),
            "/v1/models" if request.header("authorization") == Some("Bearer sk-test-key") => {
                Reply::json(
                    200,
                    &json!({ "data": [
                        { "id": "gpt-5.5" },
                        { "id": "gpt-4-turbo" },
                        { "id": "gpt-4-0613", "shutdown_date": "2026-06-01" },
                        { "id": "text-embedding-3-large" }
                    ] }),
                )
            }
            _ => Reply::json(401, &json!({})),
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = MemoryVault(Mutex::new(None));
        let models = accounts(&server.base)
            .models(
                &refresher,
                &vault,
                ProviderId::OpenAi,
                Some("sk-test-key".to_owned()),
            )
            .await
            .unwrap()
            .models;
        assert_eq!(ids(&models), ["gpt-5.5"]);
        assert_eq!(models[0].label, "GPT-5.5");
        assert_eq!(models[0].context_window, Some(400_000));
        assert_eq!(server.hits_on("/backend-api/codex/models"), 0);
    }

    #[tokio::test]
    async fn the_chatgpt_list_is_not_retired_by_the_public_catalog() {
        let server = serve(|request| match request.path() {
            "/api.json" => public_catalog(),
            _ => Reply::json(
                200,
                &json!({ "models": [{ "slug": "gpt-5.5-codex", "visibility": "list" }] }),
            ),
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = signed_in("access-1", 3_600);
        let models = accounts(&server.base)
            .models(&refresher, &vault, ProviderId::OpenAi, None)
            .await
            .unwrap()
            .models;
        assert_eq!(ids(&models), ["gpt-5.5-codex"]);
        assert_eq!(server.hits_on("/v1/models"), 0);
    }

    #[tokio::test]
    async fn a_gemini_key_follows_every_page_and_drops_retired_models() {
        let server = serve(|request| match request.path() {
            "/api.json" => public_catalog(),
            "/v1beta/models" if request.header("x-goog-api-key") == Some("gemini-test-key") => {
                if request.target.contains("pageToken=page-2") {
                    Reply::json(
                        200,
                        &json!({ "models": [
                            { "name": "models/gemini-1.5-pro", "supportedGenerationMethods": ["generateContent"] }
                        ] }),
                    )
                } else {
                    Reply::json(
                        200,
                        &json!({ "models": [
                            { "name": "models/gemini-3-pro", "supportedGenerationMethods": ["generateContent"] },
                            { "name": "models/text-embedding-004", "supportedGenerationMethods": ["embedContent"] }
                        ], "nextPageToken": "page-2" }),
                    )
                }
            }
            _ => Reply::json(401, &json!({})),
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = MemoryVault(Mutex::new(None));
        let models = accounts(&server.base)
            .models(
                &refresher,
                &vault,
                ProviderId::Gemini,
                Some("gemini-test-key".to_owned()),
            )
            .await
            .unwrap()
            .models;
        assert_eq!(ids(&models), ["gemini-3-pro"]);
        assert_eq!(models[0].label, "Gemini 3 Pro");
        assert_eq!(server.hits_on("/v1beta/models"), 2);
        assert_eq!(server.hits_on("/v1internal:fetchAvailableModels"), 0);
        let requests = server.requests.lock().unwrap();
        assert!(
            requests
                .iter()
                .filter(|request| request.path() == "/v1beta/models")
                .all(|request| !request.target.contains("gemini-test-key"))
        );
    }

    #[tokio::test]
    async fn anthropic_pages_are_followed_and_only_active_models_are_kept() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| {
                if request.target.contains("after_id=claude-a") {
                    Reply::json(
                        200,
                        &json!({ "data": [{ "id": "claude-b" }], "has_more": false }),
                    )
                } else {
                    Reply::json(
                        200,
                        &json!({ "data": [{ "id": "claude-a" }, { "id": "claude-old", "lifecycle": "retired" }], "has_more": true, "last_id": "claude-a" }),
                    )
                }
            })
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = MemoryVault(Mutex::new(None));
        let models = accounts(&server.base)
            .models(
                &refresher,
                &vault,
                ProviderId::Anthropic,
                Some("sk-ant-1".to_owned()),
            )
            .await
            .unwrap()
            .models;
        assert_eq!(ids(&models), ["claude-a", "claude-b"]);
        let requests = server.requests.lock().unwrap();
        let first = requests
            .iter()
            .find(|request| request.path() == "/v1/models")
            .unwrap();
        assert!(!first.target.contains("lifecycle"));
        assert!(first.target.contains("limit=1000"));
    }

    #[tokio::test]
    async fn the_chatgpt_list_names_the_client_version_and_the_account() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| {
                Reply::json(
                    200,
                    &json!({ "models": [
                        { "slug": "gpt-5.5-codex", "display_name": "GPT-5.5 Codex", "visibility": "list", "priority": 1 }
                    ] }),
                )
            })
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = signed_in("access-1", 3_600);
        let models = accounts(&server.base)
            .models(&refresher, &vault, ProviderId::OpenAi, None)
            .await
            .unwrap()
            .models;
        assert_eq!(ids(&models), ["gpt-5.5-codex"]);
        let requests = server.requests.lock().unwrap();
        let listed = requests
            .iter()
            .find(|request| request.path() == "/backend-api/codex/models")
            .unwrap();
        assert!(listed.target.contains("client_version="));
        assert_eq!(listed.header("chatgpt-account-id"), Some("account-1"));
        assert_eq!(listed.method, "GET");
    }

    #[tokio::test]
    async fn a_google_sign_in_lists_the_code_assist_models_of_its_project() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| match request.path() {
                "/v1internal:loadCodeAssist" => {
                    Reply::json(200, &json!({ "cloudaicompanionProject": "project-7" }))
                }
                "/v1internal:fetchAvailableModels" if request.body.contains("project-7") => {
                    Reply::json(
                        200,
                        &json!({ "models": { "gemini-3-pro": { "displayName": "Gemini 3 Pro" } } }),
                    )
                }
                _ => Reply::json(400, &json!({})),
            })
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = signed_in("access-1", 3_600);
        let models = accounts(&server.base)
            .models(&refresher, &vault, ProviderId::Gemini, None)
            .await
            .unwrap()
            .models;
        assert_eq!(ids(&models), ["gemini-3-pro"]);
        assert_eq!(models[0].label, "Gemini 3 Pro");
        assert_eq!(server.hits_on("/v1beta/models"), 0);
    }

    #[tokio::test]
    async fn a_forbidden_sign_in_is_an_error_without_a_renewal() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| match request.path() {
                "/token" => renewed_token(),
                _ => Reply::json(403, &json!({})),
            })
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = signed_in("access-1", 3_600);
        let failure = accounts(&server.base)
            .models(&refresher, &vault, ProviderId::OpenAi, None)
            .await
            .unwrap_err();
        let Failure::Failed(message) = failure else {
            panic!("a forbidden list is an error, not a sign-in");
        };
        assert!(message.contains("403"));
        assert_eq!(server.hits_on("/token"), 0);
        assert_eq!(server.hits_on("/backend-api/codex/models"), 1);
    }

    #[tokio::test]
    async fn a_revoked_sign_in_says_the_api_key_is_used_and_names_it() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| match request.path() {
                "/token" => Reply::json(400, &json!({ "error": "invalid_grant" })),
                _ => gpt_list(),
            })
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = signed_in("access-1", -30);
        let listed = accounts(&server.base)
            .models(
                &refresher,
                &vault,
                ProviderId::OpenAi,
                Some("sk-ant-1".to_owned()),
            )
            .await
            .unwrap();
        assert!(
            listed
                .notice
                .is_some_and(|notice| notice.contains("API key"))
        );
        assert_eq!(listed.credential, Credential::ApiKey("sk-ant-1".to_owned()));
        assert!(refresher.is_revoked(ProviderId::OpenAi));
    }

    #[tokio::test]
    async fn a_sign_in_names_the_renewed_tokens_it_listed_with() {
        let server = serve(|request| {
            no_public_catalog(request).unwrap_or_else(|| match request.path() {
                "/token" => renewed_token(),
                _ => gpt_list(),
            })
        })
        .await;
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = signed_in("access-1", -30);
        let listed = accounts(&server.base)
            .models(&refresher, &vault, ProviderId::OpenAi, None)
            .await
            .unwrap();
        assert_eq!(listed.notice, None);
        let Credential::OAuth(tokens) = listed.credential else {
            panic!("a sign-in lists with its tokens");
        };
        assert_eq!(tokens.access, "access-2");
        assert_eq!(tokens.account_id.as_deref(), Some("account-1"));
    }

    #[tokio::test]
    async fn an_unanswered_public_catalog_does_not_hold_the_account_list() {
        let silent = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let silent_url = format!("http://{}/api.json", silent.local_addr().unwrap());
        let server = serve(|_| claude_list()).await;
        let mut accounts = accounts(&server.base);
        accounts.public = PublicCatalog::new(silent_url);
        let refresher = Refresher::with_token_url(format!("{}/token", server.base));
        let vault = MemoryVault(Mutex::new(None));
        let started = std::time::Instant::now();
        let models = accounts
            .models(
                &refresher,
                &vault,
                ProviderId::Anthropic,
                Some("sk-ant-1".to_owned()),
            )
            .await
            .unwrap()
            .models;
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(ids(&models), ["claude-opus-5-5"]);
        assert_eq!(models[0].label, "Claude Opus 5.5");
        assert_eq!(models[0].context_window, None);
        drop(silent);
    }

    #[test]
    fn the_codex_client_version_is_a_current_release() {
        let version = super::codex_client_version();
        assert_eq!(version, "0.172.0");
        assert!(
            version
                .split('.')
                .all(|part| !part.is_empty() && part.chars().all(|digit| digit.is_ascii_digit()))
        );
    }

    fn listed_ids(listed: &[Listed]) -> Vec<&str> {
        listed.iter().map(|model| model.id.as_str()).collect()
    }

    #[test]
    fn the_chatgpt_list_keeps_listed_slugs_in_priority_order() {
        let body = json!({ "models": [
            { "slug": "gpt-5.5", "display_name": "GPT-5.5", "visibility": "list", "priority": 3,
              "context_window": 400_000,
              "supported_reasoning_levels": [{ "effort": "low" }, { "effort": "medium" }, { "effort": "high" }] },
            { "slug": "gpt-5.5-codex", "visibility": "list", "priority": 1 },
            { "slug": "gpt-internal", "visibility": "hide", "priority": 0 },
            { "slug": "gpt-retired", "visibility": "none", "priority": 2 },
            { "id": "no-slug", "visibility": "list" }
        ] });
        let listed = chatgpt_models(&body).unwrap();
        assert_eq!(listed_ids(&listed), ["gpt-5.5-codex", "gpt-5.5"]);
        assert_eq!(listed[1].label.as_deref(), Some("GPT-5.5"));
        assert_eq!(listed[1].context_window, Some(400_000));
        assert_eq!(
            listed[1].efforts.as_deref(),
            Some(
                ["none", "low", "medium", "high"]
                    .map(str::to_owned)
                    .as_slice()
            )
        );
        assert_eq!(listed[0].efforts, None);
        assert_eq!(
            chatgpt_models(&json!({ "data": [] })),
            Err(ListError::Unreadable)
        );
    }

    #[test]
    fn cloud_code_models_are_read_from_an_object_keyed_by_id() {
        let body = json!({ "models": {
            "gemini-3-pro": { "displayName": "Gemini 3 Pro", "model": "MODEL_ONE", "supportsThinking": true,
                              "maxTokens": 1_048_576, "maxOutputTokens": 65_536,
                              "quotaInfo": { "remainingFraction": 0.25, "resetTime": "2026-11-30T10:00:00Z" } },
            "gemini-2.5-flash": { "displayName": "Gemini 2.5 Flash", "supportsThinking": false,
                                  "quotaInfo": { "remainingFraction": 0.0, "resetTime": "2026-11-29T18:30:00Z" } },
            "gemini-old": { "displayName": "Old", "disabled": true },
            "gemini-embedding-001": { "displayName": "Embedding" },
            "chat_20706": { "displayName": "Internal" }
        } });
        let listed = cloud_code_models(&body, "2026-11-29").unwrap();
        let mut names = listed_ids(&listed);
        names.sort_unstable();
        assert_eq!(names, ["gemini-2.5-flash", "gemini-3-pro"]);
        let pro = listed
            .iter()
            .find(|model| model.id == "gemini-3-pro")
            .unwrap();
        assert_eq!(pro.label.as_deref(), Some("Gemini 3 Pro (25% quota left)"));
        assert_eq!(pro.context_window, Some(1_048_576));
        assert_eq!(pro.max_output, Some(65_536));
        assert_eq!(pro.efforts, None);
        let flash = listed
            .iter()
            .find(|model| model.id == "gemini-2.5-flash")
            .unwrap();
        assert_eq!(
            flash.label.as_deref(),
            Some("Gemini 2.5 Flash (no quota left until 18:30 UTC)")
        );
        assert_eq!(
            flash.efforts.as_deref(),
            Some(["none".to_owned()].as_slice())
        );
        assert_eq!(
            cloud_code_models(&json!({ "models": [] }), "2026-11-29"),
            Err(ListError::Unreadable)
        );
        assert_eq!(
            cloud_code_models(&json!({ "models": {} }), "2026-11-29"),
            Ok(Vec::new())
        );
    }

    #[test]
    fn anthropic_keeps_active_models_with_their_limits_and_efforts() {
        let body = json!({
            "data": [
                { "id": "claude-opus-5-5", "display_name": "Claude Opus 5.5", "lifecycle": "active",
                  "max_input_tokens": 1_000_000, "max_tokens": 128_000,
                  "capabilities": { "effort": { "supported": true, "levels": ["low", "medium", "high", "max"] } } },
                { "id": "claude-3-opus", "lifecycle": "deprecated" },
                { "id": "claude-haiku-4-5", "capabilities": { "effort": { "supported": false } } }
            ],
            "has_more": true,
            "last_id": "claude-haiku-4-5"
        });
        let page = anthropic_page(&body).unwrap();
        assert_eq!(
            listed_ids(&page.models),
            ["claude-opus-5-5", "claude-haiku-4-5"]
        );
        let opus = &page.models[0];
        assert_eq!(opus.context_window, Some(1_000_000));
        assert_eq!(opus.max_output, Some(128_000));
        assert_eq!(
            opus.efforts.as_deref(),
            Some(
                ["none", "low", "medium", "high", "max"]
                    .map(str::to_owned)
                    .as_slice()
            )
        );
        assert_eq!(
            page.models[1].efforts.as_deref(),
            Some(["none".to_owned()].as_slice())
        );
        assert_eq!(page.next.as_deref(), Some("claude-haiku-4-5"));
        let last = anthropic_page(&json!({ "data": [], "has_more": false })).unwrap();
        assert_eq!(last.models, Vec::<Listed>::new());
        assert_eq!(last.next, None);
        assert!(anthropic_page(&json!({ "error": {} })).is_err());
    }

    #[test]
    fn gemini_keeps_generating_chat_models_and_follows_the_page_token() {
        let body = json!({
            "models": [
                { "name": "models/gemini-3-pro", "displayName": "Gemini 3 Pro", "inputTokenLimit": 1_048_576,
                  "outputTokenLimit": 65_536, "thinking": true,
                  "supportedGenerationMethods": ["generateContent", "countTokens"] },
                { "name": "models/gemini-2.0-flash-lite", "supportedGenerationMethods": ["streamGenerateContent"], "thinking": false },
                { "name": "models/text-embedding-004", "supportedGenerationMethods": ["embedContent"] },
                { "name": "models/gemini-embedding-001", "supportedGenerationMethods": ["generateContent"] },
                { "name": "models/imagen-4", "supportedGenerationMethods": ["predict"] },
                { "name": "models/gemini-2.5-flash-preview-tts", "supportedGenerationMethods": ["generateContent"] },
                { "name": "models/gemini-live-2.5", "supportedGenerationMethods": ["generateContent"] },
                { "name": "models/veo-3", "supportedGenerationMethods": ["generateContent"] },
                { "name": "models/gemini-no-methods" }
            ],
            "nextPageToken": "page-2"
        });
        let page = gemini_page(&body).unwrap();
        assert_eq!(
            listed_ids(&page.models),
            ["gemini-3-pro", "gemini-2.0-flash-lite"]
        );
        assert_eq!(page.models[0].label.as_deref(), Some("Gemini 3 Pro"));
        assert_eq!(page.models[0].context_window, Some(1_048_576));
        assert_eq!(page.models[0].efforts, None);
        assert_eq!(
            page.models[1].efforts.as_deref(),
            Some(["none".to_owned()].as_slice())
        );
        assert_eq!(page.next.as_deref(), Some("page-2"));
        assert_eq!(
            gemini_page(&json!({ "models": [], "nextPageToken": "" }))
                .unwrap()
                .next,
            None
        );
    }

    #[test]
    fn openai_keeps_chat_models_that_are_not_shutting_down() {
        let body = json!({ "data": [
            { "id": "gpt-5.5" },
            { "id": "gpt-5.5-codex", "shutdown_date": null },
            { "id": "o4-mini" },
            { "id": "codex-mini-latest" },
            { "id": "gpt-4-0613", "shutdown_date": "2026-06-01" },
            { "id": "text-embedding-3-large" },
            { "id": "gpt-image-1" },
            { "id": "gpt-4o-mini-tts" },
            { "id": "gpt-4o-audio-preview" },
            { "id": "gpt-realtime" },
            { "id": "omni-moderation-latest" },
            { "id": "dall-e-3" },
            { "id": "whisper-1" },
            { "id": "babbage-002" }
        ] });
        let listed = openai_models(&body).unwrap();
        assert_eq!(
            listed_ids(&listed),
            ["gpt-5.5", "gpt-5.5-codex", "o4-mini", "codex-mini-latest"]
        );
        assert_eq!(openai_models(&Value::Null), Err(ListError::Unreadable));
    }
}
