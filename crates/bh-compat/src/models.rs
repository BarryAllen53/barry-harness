use std::time::Duration;

use bh_provider::{
    ProviderError,
    http::{bearer_header, client_builder, read_limited, sensitive_header, validate_base_url},
};
use bh_types::{AuthStyle, ModelSource, Protocol, ProviderSpec};
use reqwest::{
    Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};

const CLIENT_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const BODY_LIMIT: usize = 4 * 1024 * 1024;
const BODY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedModel {
    pub id: String,
    pub label: String,
    pub family: Option<String>,
    pub api: Option<String>,
    pub context_window: Option<u32>,
    pub max_output: Option<u32>,
    pub efforts: Vec<String>,
    pub free: bool,
}

pub fn family_of(id: &str) -> &'static str {
    const FAMILIES: [(&str, &str); 27] = [
        ("claude", "Claude"),
        ("gpt", "GPT"),
        ("gemini", "Gemini"),
        ("gemma", "Gemma"),
        ("deepseek", "DeepSeek"),
        ("glm", "GLM"),
        ("kimi", "Kimi"),
        ("qwen", "Qwen"),
        ("minimax", "MiniMax"),
        ("grok", "Grok"),
        ("mimo", "MiMo"),
        ("mistral", "Mistral"),
        ("magistral", "Mistral"),
        ("llama", "Llama"),
        ("command", "Cohere"),
        ("hunyuan", "Hunyuan"),
        ("longcat", "LongCat"),
        ("step", "Step"),
        ("olmo", "OLMo"),
        ("nemotron", "Nemotron"),
        ("sonar", "Perplexity"),
        ("codestral", "Mistral"),
        ("muse", "Muse"),
        ("beam", "Beam"),
        ("flint", "Flint"),
        ("north", "North"),
        ("solar", "Upstage"),
    ];
    if id.eq_ignore_ascii_case("big-pickle") {
        return "OpenCode";
    }
    let lowered = id.to_ascii_lowercase();
    FAMILIES
        .iter()
        .find(|(prefix, _)| lowered.starts_with(prefix))
        .map_or("Other", |(_, family)| *family)
}

pub async fn list_models(
    spec: &ProviderSpec,
    key: Option<&str>,
) -> Result<Vec<ListedModel>, ProviderError> {
    spec.validate()
        .map_err(|error| ProviderError::InvalidRequest {
            reason: error.to_string(),
        })?;
    let ModelSource::Live {
        path,
        list_key,
        id_key,
        label_key,
    } = &spec.models
    else {
        return Ok(static_models(spec));
    };
    let Some(url) = spec
        .models_url
        .as_deref()
        .and_then(|listed| Url::parse(listed).ok())
        .or_else(|| models_url(&spec.base_url, path))
    else {
        tracing::warn!(provider = %spec.id, "the model list URL cannot be built");
        return Ok(static_models(spec));
    };
    let Ok(client) = client_builder(&url, CONNECT_TIMEOUT)
        .timeout(CLIENT_TIMEOUT)
        .build()
    else {
        tracing::warn!(provider = %spec.id, "the model list client could not start");
        return Ok(static_models(spec));
    };
    let request = client.get(url).headers(headers(spec, key));
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(
                provider = %spec.id,
                error = %error.without_url(),
                "the model list request failed"
            );
            return Ok(static_models(spec));
        }
    };
    if !response.status().is_success() {
        tracing::warn!(
            provider = %spec.id,
            status = %response.status(),
            "the model list request was refused"
        );
        return Ok(static_models(spec));
    }
    let body = read_limited(response, BODY_LIMIT, BODY_TIMEOUT).await;
    let required_api = spec
        .filter_models_by_protocol
        .then(|| api_name(spec.protocol));
    let routable_only = !spec.routes.is_empty();
    let parsed = parse(
        &body,
        list_key,
        id_key,
        label_key.as_deref(),
        required_api,
        routable_only,
    );
    remember_apis(&spec.id, &parsed);
    if parsed.is_empty() {
        tracing::warn!(provider = %spec.id, "the model list was empty");
        return Ok(static_models(spec));
    }
    Ok(parsed)
}

static LEARNED: std::sync::Mutex<
    Option<std::collections::HashMap<String, std::collections::HashMap<String, String>>>,
> = std::sync::Mutex::new(None);

fn remember_apis(provider: &str, models: &[ListedModel]) {
    let Ok(mut learned) = LEARNED.lock() else {
        return;
    };
    let slot = learned
        .get_or_insert_with(std::collections::HashMap::new)
        .entry(provider.to_owned())
        .or_default();
    for model in models {
        if let Some(api) = &model.api {
            slot.insert(model.id.clone(), api.clone());
        }
    }
}

pub fn api_for(provider: &str, model: &str) -> Option<String> {
    let learned = LEARNED.lock().ok()?;
    learned.as_ref()?.get(provider)?.get(model).cloned()
}

fn models_url(base_url: &str, path: &str) -> Option<Url> {
    let base = validate_base_url(base_url).ok()?;
    Url::parse(&format!("{}{path}", base.as_str().trim_end_matches('/'))).ok()
}

fn headers(spec: &ProviderSpec, key: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    match &spec.auth {
        AuthStyle::Bearer => {
            if let Some(key) = key
                && let Ok(header) = bearer_header(key)
            {
                headers.insert(reqwest::header::AUTHORIZATION, header);
            }
        }
        AuthStyle::Header { name } => {
            if let (Some(key), Ok(name)) = (key, HeaderName::from_bytes(name.as_bytes()))
                && let Ok(header) = sensitive_header(key)
            {
                headers.insert(name, header);
            }
        }
        AuthStyle::XApiKey => {
            if let Some(key) = key
                && let Ok(header) = sensitive_header(key)
            {
                headers.insert(HeaderName::from_static("x-api-key"), header);
            }
        }
        AuthStyle::None => {}
    }
    if spec.send_version {
        headers.insert(
            HeaderName::from_static("anthropic-version"),
            HeaderValue::from_static(bh_anthropic::ANTHROPIC_VERSION),
        );
    }
    for (name, value) in &spec.extra_headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            headers.insert(name, value);
        }
    }
    headers
}

fn api_name(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "chat-completions",
        Protocol::OpenAiResponses => "responses",
        Protocol::AnthropicMessages => "messages",
    }
}

const OTHER_KINDS: [&str; 8] = [
    "decision",
    "embedding",
    "image",
    "realtime",
    "transcription",
    "video",
    "audio",
    "moderation",
];

fn is_chat_entry(item: &serde_json::Value) -> bool {
    match item.get("type").and_then(serde_json::Value::as_str) {
        Some(kind) => !OTHER_KINDS
            .iter()
            .any(|other| kind.eq_ignore_ascii_case(other)),
        None => true,
    }
}

const MEDIA_MARKERS: [&str; 22] = [
    "embedding",
    "image",
    "video",
    "i2v",
    "r2v",
    "t2v",
    "seedance",
    "kling",
    "vidu",
    "wan2",
    "wan3",
    "dall-e",
    "sora",
    "veo",
    "tts",
    "whisper",
    "transcribe",
    "audio",
    "realtime",
    "moderation",
    "motion-control",
    "upscale",
];

fn is_chat_id(id: &str) -> bool {
    let lowered = id.to_ascii_lowercase();
    !MEDIA_MARKERS.iter().any(|marker| lowered.contains(marker))
}

pub fn api_of_entry(item: &serde_json::Value) -> Option<String> {
    let known = |name: &str| {
        matches!(name, "chat-completions" | "responses" | "messages").then(|| name.to_owned())
    };
    if let Some(recommended) = item
        .get("recommended_api")
        .and_then(serde_json::Value::as_str)
        .and_then(known)
    {
        return Some(recommended);
    }
    let api = item.get("api")?.as_object()?;
    api.keys().find_map(|key| known(key))
}

fn family_of_entry(item: &serde_json::Value, id: &str) -> String {
    let listed = item.get("family").and_then(serde_json::Value::as_str);
    if let Some(listed) = listed {
        let mapped = family_of(listed);
        if mapped != "Other" {
            return mapped.to_owned();
        }
    }
    family_of(id).to_owned()
}

const KNOWN_APIS: [&str; 3] = ["chat-completions", "responses", "messages"];

fn serves_known_family(item: &serde_json::Value) -> bool {
    let declared: Vec<&str> = item
        .get("api")
        .and_then(serde_json::Value::as_object)
        .map_or_else(Vec::new, |api| api.keys().map(String::as_str).collect());
    let recommended = item
        .get("recommended_api")
        .and_then(serde_json::Value::as_str);
    if declared.is_empty() && recommended.is_none() {
        return true;
    }
    declared.iter().any(|name| KNOWN_APIS.contains(name))
        || recommended.is_some_and(|name| KNOWN_APIS.contains(&name))
}

fn served_here(item: &serde_json::Value, required_api: &str) -> bool {
    let Some(api) = item.get("api").and_then(serde_json::Value::as_object) else {
        return true;
    };
    api.contains_key(required_api)
}

fn parse(
    body: &[u8],
    list_key: &str,
    id_key: &str,
    label_key: Option<&str>,
    required_api: Option<&str>,
    routable_only: bool,
) -> Vec<ListedModel> {
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(items) = body.get(list_key).and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter(|item| is_chat_entry(item))
        .filter(|item| required_api.is_none_or(|required| served_here(item, required)))
        .filter(|item| !routable_only || serves_known_family(item))
        .filter_map(|item| {
            let id = item.get(id_key)?.as_str()?.trim();
            if id.is_empty() || !is_chat_id(id) {
                return None;
            }
            let label = label_key
                .and_then(|key| item.get(key))
                .and_then(serde_json::Value::as_str)
                .map_or_else(|| id.to_owned(), str::to_owned);
            Some(ListedModel {
                id: id.to_owned(),
                label,
                family: Some(family_of_entry(item, id)),
                api: api_of_entry(item),
                context_window: number(
                    item,
                    &["context_window", "context_length", "max_context_length"],
                )
                .or_else(|| nested_number(item, "limit", "context")),
                max_output: number(item, &["max_output_tokens", "max_completion_tokens"])
                    .or_else(|| nested_number(item, "limit", "output"))
                    .or_else(|| nested_number(item, "top_provider", "max_completion_tokens")),
                efforts: efforts_of(item),
                free: is_free(item),
            })
        })
        .collect()
}

fn is_free(item: &serde_json::Value) -> bool {
    let Some(text) = item.get("cost").and_then(|cost| cost.get("text")) else {
        return false;
    };
    let costs_nothing = |side: &str| {
        text.get(side)
            .and_then(|entry| entry.get("price"))
            .and_then(serde_json::Value::as_f64)
            .is_some_and(|price| price.abs() < f64::EPSILON)
    };
    costs_nothing("input") && costs_nothing("output")
}

fn static_models(spec: &ProviderSpec) -> Vec<ListedModel> {
    spec.fallback_models
        .iter()
        .map(|id| ListedModel {
            id: id.clone(),
            label: id.clone(),
            family: Some(family_of(id).to_owned()),
            api: None,
            context_window: spec.context_window,
            max_output: spec.max_output,
            efforts: Vec::new(),
            free: false,
        })
        .collect()
}

fn number(item: &serde_json::Value, names: &[&str]) -> Option<u32> {
    names
        .iter()
        .find_map(|name| item.get(name))
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

fn nested_number(item: &serde_json::Value, object: &str, field: &str) -> Option<u32> {
    item.get(object)?
        .get(field)
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

const KNOWN_EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn efforts_of(item: &serde_json::Value) -> Vec<String> {
    let listed = item
        .get("capabilities")
        .and_then(|capabilities| capabilities.get("reasoning"))
        .and_then(|reasoning| reasoning.get("effort"))
        .and_then(serde_json::Value::as_array);
    let Some(listed) = listed else {
        return Vec::new();
    };
    listed
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_ascii_lowercase)
        .filter(|effort| KNOWN_EFFORTS.contains(&effort.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bh_types::{AuthStyle, ModelSource, Protocol, ProviderGroup, ProviderSpec, ReasoningStyle};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::{ListedModel, list_models};

    fn spec(base_url: &str, models: ModelSource, fallback: &[&str]) -> ProviderSpec {
        ProviderSpec {
            id: "example".to_owned(),
            name: "Example".to_owned(),
            group: ProviderGroup::Gateway,
            base_url: base_url.to_owned(),
            protocol: Protocol::OpenAiChat,
            auth: AuthStyle::Bearer,
            extra_headers: Vec::new(),
            models,
            fallback_models: fallback.iter().map(|id| (*id).to_owned()).collect(),
            models_dev_key: None,
            reasoning: ReasoningStyle::None,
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

    fn live() -> ModelSource {
        ModelSource::Live {
            path: "/models".to_owned(),
            list_key: "data".to_owned(),
            id_key: "id".to_owned(),
            label_key: Some("name".to_owned()),
        }
    }

    async fn serve(response: &'static str) -> String {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0_u8; 1024];
            let _ = socket.read(&mut buffer).await;
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        });
        base
    }

    #[tokio::test]
    async fn a_live_list_is_read_from_the_spec_keys() {
        let base = serve(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 55\r\n\r\n{\"data\":[{\"id\":\"a-model\",\"name\":\"A Model\"}]}",
        )
        .await;
        let listed = list_models(&spec(&base, live(), &["fallback"]), Some("sk-1"))
            .await
            .expect("a live list is read");
        assert_eq!(
            listed,
            [ListedModel {
                id: "a-model".to_owned(),
                label: "A Model".to_owned(),
                family: Some("Other".to_owned()),
                api: None,
                context_window: None,
                max_output: None,
                efforts: Vec::new(),
                free: false,
            }]
        );
    }

    #[test]
    fn a_model_is_free_only_when_both_listed_prices_are_zero() {
        let body = serde_json::json!({
            "data": [
                {
                    "id": "big-pickle",
                    "cost": { "text": { "input": { "price": 0, "cache": { "read": 0 } }, "output": { "price": 0 } } }
                },
                {
                    "id": "glm-5.3",
                    "cost": { "text": { "input": { "price": 0.56 }, "output": { "price": 1.76 } } }
                },
                {
                    "id": "half-priced",
                    "cost": { "text": { "input": { "price": 0 }, "output": { "price": 2 } } }
                },
                {
                    "id": "input-only",
                    "cost": { "text": { "input": { "price": 0 } } }
                },
                { "id": "no-cost" }
            ]
        });
        let listed = super::parse(
            &serde_json::to_vec(&body).unwrap(),
            "data",
            "id",
            None,
            None,
            false,
        );
        let free: Vec<(&str, bool)> = listed
            .iter()
            .map(|model| (model.id.as_str(), model.free))
            .collect();
        assert_eq!(
            free,
            [
                ("big-pickle", true),
                ("glm-5.3", false),
                ("half-priced", false),
                ("input-only", false),
                ("no-cost", false),
            ]
        );
    }

    #[tokio::test]
    async fn a_refused_or_unreadable_list_falls_back_to_the_static_models() {
        let refused =
            serve("HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\n\r\n").await;
        let listed = list_models(&spec(&refused, live(), &["fallback"]), Some("sk-1"))
            .await
            .expect("a refused list falls back");
        assert_eq!(listed[0].id, "fallback");
        let html = serve(
            "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: 13\r\n\r\n<html></html>",
        )
        .await;
        let listed = list_models(&spec(&html, live(), &["fallback"]), Some("sk-1"))
            .await
            .expect("an unreadable body falls back");
        assert_eq!(listed[0].id, "fallback");
    }

    #[test]
    fn limits_and_efforts_are_read_from_the_list_entry() {
        let body = serde_json::json!({
            "data": [
                {
                    "id": "glm-5.3",
                    "name": "GLM-5.3",
                    "limit": { "context": 1_000_000, "output": 131_072 },
                    "capabilities": { "reasoning": { "effort": ["low", "high", "max"] } }
                },
                {
                    "id": "plain",
                    "limit": { "context": 200_000 },
                    "max_output_tokens": 8192
                }
            ]
        });
        let listed = super::parse(
            &serde_json::to_vec(&body).unwrap(),
            "data",
            "id",
            Some("name"),
            None,
            false,
        );
        assert_eq!(listed[0].context_window, Some(1_000_000));
        assert_eq!(listed[0].max_output, Some(131_072));
        assert_eq!(listed[0].efforts, ["low", "high", "max"]);
        assert_eq!(listed[1].context_window, Some(200_000));
        assert_eq!(listed[1].max_output, Some(8_192));
        assert_eq!(listed[1].efforts, Vec::<String>::new());
        assert_eq!(listed[0].family.as_deref(), Some("GLM"));
        assert_eq!(super::family_of("claude-sonnet-5-5"), "Claude");
        assert_eq!(super::family_of("gpt-6-luna"), "GPT");
        assert_eq!(super::family_of("gemini-4-argon"), "Gemini");
        assert_eq!(super::family_of("unknown-model"), "Other");
        assert!(super::is_chat_id("glm-5.3"));
        assert!(!super::is_chat_id("kling-3.0-i2v"));
        assert!(!super::is_chat_id("qwen3.7-text-embedding"));
        assert!(!super::is_chat_id("wan3.0-video"));
    }

    #[test]
    fn only_chat_entries_that_serve_this_protocol_are_kept() {
        let body = serde_json::json!({
            "data": [
                { "id": "glm-5.3", "type": "chat", "api": { "chat-completions": {} } },
                { "id": "claude-sonnet-5-5", "type": "chat", "api": { "messages": {} } },
                { "id": "gpt-6.1-sol", "type": "chat", "api": { "responses": {} } },
                { "id": "gemini-4-argon", "type": "chat", "api": { "generate-content": {} } },
                { "id": "text-embedding-3-small", "type": "embedding" },
                { "id": "jev-1.14", "type": "decision" },
                { "id": "no-metadata" }
            ]
        });
        let bytes = serde_json::to_vec(&body).unwrap();
        let chat = super::parse(&bytes, "data", "id", None, Some("chat-completions"), false);
        let ids: Vec<&str> = chat.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, ["glm-5.3", "no-metadata"]);
        let messages = super::parse(&bytes, "data", "id", None, Some("messages"), false);
        let ids: Vec<&str> = messages.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, ["claude-sonnet-5-5", "no-metadata"]);
        let unfiltered = super::parse(&bytes, "data", "id", None, None, false);
        assert_eq!(unfiltered.len(), 5);
        let routable = super::parse(&bytes, "data", "id", None, None, true);
        let ids: Vec<&str> = routable.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(
            ids,
            ["glm-5.3", "claude-sonnet-5-5", "gpt-6.1-sol", "no-metadata"]
        );
    }

    #[tokio::test]
    async fn a_static_source_never_opens_a_request() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let listed = list_models(&spec(&base, ModelSource::Static, &["only-model"]), None)
            .await
            .expect("a static list is returned");
        assert_eq!(listed[0].id, "only-model");
        let reached = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
        assert!(reached.is_err(), "a request reached the server");
    }

    #[tokio::test]
    async fn an_unreachable_host_falls_back() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let listed = list_models(&spec(&base, live(), &["fallback"]), Some("sk-1"))
            .await
            .expect("an unreachable host falls back");
        assert_eq!(listed[0].id, "fallback");
    }
}
