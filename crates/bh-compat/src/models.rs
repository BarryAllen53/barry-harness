use std::time::Duration;

use bh_provider::{
    ProviderError, TimeoutPhase,
    http::{bearer_header, client_builder, read_limited, sensitive_header, validate_base_url},
    parse_retry_after, redact_secrets,
};
use bh_types::{AuthStyle, ErrorCode, ModelSource, Protocol, ProviderSpec};
use reqwest::{
    Url,
    header::{HeaderMap, HeaderName, HeaderValue, RETRY_AFTER},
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
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    pub price: Option<bh_types::Price>,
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
        return Ok(typed_models(spec));
    };
    let url = spec
        .models_url
        .as_deref()
        .and_then(|listed| Url::parse(listed).ok())
        .or_else(|| models_url(&spec.base_url, path))
        .ok_or_else(|| ProviderError::InvalidRequest {
            reason: "the model list address cannot be built".to_owned(),
        })?;
    let headers = headers(spec, key);
    let vercel = spec.id == "vercel";
    if vercel
        && (key.is_none_or(|value| value.trim().is_empty())
            || !headers.contains_key(reqwest::header::AUTHORIZATION))
    {
        return Err(ProviderError::Auth {
            message: "Vercel AI Gateway needs a valid API key to list models.".to_owned(),
        });
    }
    let client = client_builder(&url, CONNECT_TIMEOUT)
        .timeout(CLIENT_TIMEOUT)
        .build()
        .map_err(|error| ProviderError::Transport {
            message: redact_secrets(&error.without_url().to_string()),
        })?;
    let response = client
        .get(url)
        .headers(headers)
        .send()
        .await
        .map_err(|error| {
            let error = request_failure(error);
            tracing::warn!(
                provider = %spec.id,
                %error,
                "the model list request failed"
            );
            error
        })?;
    let status = response.status();
    if !status.is_success() {
        tracing::warn!(
            provider = %spec.id,
            status = %status,
            "the model list request was refused"
        );
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_retry_after);
        let body = read_limited(response, BODY_LIMIT, BODY_TIMEOUT).await;
        return Err(ProviderError::http(
            status.as_u16(),
            &body,
            None,
            retry_after,
        ));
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
        &spec.id,
    )
    .inspect_err(|_| {
        tracing::warn!(provider = %spec.id, "the model list answer could not be read");
    })?;
    if parsed.is_empty() {
        tracing::warn!(provider = %spec.id, "the model list was empty");
        return Err(no_models());
    }
    Ok(parsed)
}

fn no_models() -> ProviderError {
    ProviderError::Reported {
        code: ErrorCode::ModelUnavailable,
        message: "the provider lists no models this key can use".to_owned(),
    }
}

pub fn lists_no_models(error: &ProviderError) -> bool {
    matches!(
        error,
        ProviderError::Reported {
            code: ErrorCode::ModelUnavailable,
            ..
        }
    )
}

fn request_failure(error: reqwest::Error) -> ProviderError {
    if error.is_timeout() {
        ProviderError::Timeout {
            phase: TimeoutPhase::FirstEvent,
        }
    } else {
        ProviderError::Transport {
            message: redact_secrets(&error.without_url().to_string()),
        }
    }
}

fn unreadable(message: &str) -> ProviderError {
    ProviderError::Protocol {
        message: message.to_owned(),
    }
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
    provider: &str,
) -> Result<Vec<ListedModel>, ProviderError> {
    let vercel = provider == "vercel";
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |passed| passed.as_secs());
    let body = serde_json::from_slice::<serde_json::Value>(body)
        .map_err(|_| unreadable("the model list answer is not JSON"))?;
    let items = body
        .get(list_key)
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| unreadable("the model list answer holds no list of models"))?;
    Ok(items
        .iter()
        .filter(|item| {
            if vercel {
                item.get("type").and_then(serde_json::Value::as_str) == Some("language")
            } else {
                is_chat_entry(item)
            }
        })
        .filter(|item| required_api.is_none_or(|required| served_here(item, required)))
        .filter(|item| !routable_only || serves_known_family(item))
        .filter_map(|item| {
            let id = item.get(id_key)?.as_str()?.trim();
            if id.is_empty() || (!vercel && !is_chat_id(id)) {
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
                    .or_else(|| {
                        if vercel {
                            number(item, &["max_tokens"])
                        } else {
                            None
                        }
                    })
                    .or_else(|| nested_number(item, "limit", "output"))
                    .or_else(|| nested_number(item, "top_provider", "max_completion_tokens")),
                efforts: efforts_of(provider, id, item),
                free: is_free(item),
                tools: tools_of(item),
                vision: vision_of(item),
                price: bh_types::Price::from_model_entry(item, now),
            })
        })
        .collect())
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

fn tools_of(item: &serde_json::Value) -> Option<bool> {
    if let Some(tools) = item.get("capabilities").and_then(|caps| caps.get("tools")) {
        return tools.as_bool();
    }
    if let Some(tools) = item.get("tool_call") {
        return tools.as_bool();
    }
    item.get("supported_parameters")
        .and_then(serde_json::Value::as_array)
        .map(|parameters| {
            parameters
                .iter()
                .filter_map(serde_json::Value::as_str)
                .any(|parameter| parameter == "tools")
        })
}

fn vision_of(item: &serde_json::Value) -> Option<bool> {
    if let Some(attachment) = item.get("attachment") {
        return attachment.as_bool();
    }
    if let Some(vision) = item.get("vision") {
        return vision.as_bool();
    }
    if let Some(attachment) = item
        .get("capabilities")
        .and_then(|caps| caps.get("attachment"))
    {
        return attachment.as_bool();
    }
    let lists = [
        item.get("modalities").and_then(|value| value.get("input")),
        item.get("architecture")
            .and_then(|value| value.get("input_modalities")),
        item.get("input_modalities"),
    ];
    lists.into_iter().flatten().find_map(|input| {
        input.as_array().map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .any(|kind| kind == "image" || kind.starts_with("image/"))
        })
    })
}

fn typed_models(spec: &ProviderSpec) -> Vec<ListedModel> {
    spec.static_models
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
            tools: None,
            vision: None,
            price: None,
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

fn efforts_of(provider: &str, id: &str, item: &serde_json::Value) -> Vec<String> {
    use serde_json::Value;
    let reasoning = &item["reasoning"];
    let capability = &item["capabilities"]["reasoning"];
    if [reasoning, capability]
        .iter()
        .any(|entry| entry.as_bool() == Some(false) || entry["supported"] == false)
    {
        return vec!["none".to_owned()];
    }
    let option = item["reasoning_options"].as_array().and_then(|options| {
        options.iter().find_map(|option| {
            (option["type"] == "effort")
                .then(|| option["values"].as_array())
                .flatten()
        })
    });
    let listed = option.or_else(|| {
        [
            &capability["effort"],
            &capability["efforts"],
            &item["reasoning_efforts"],
            &reasoning["supported_efforts"],
            &reasoning["efforts"],
            &reasoning["options"],
            &item["supported_reasoning_efforts"],
            &item["capabilities"]["effort"]["levels"],
        ]
        .into_iter()
        .find_map(Value::as_array)
    });
    if let Some(values) = listed {
        let mut levels = Vec::new();
        for value in values {
            let Some(name) = value
                .as_str()
                .or_else(|| value["effort"].as_str())
                .or_else(|| value["level"].as_str())
            else {
                continue;
            };
            let mut level = name.trim().to_ascii_lowercase();
            if provider == "refuseless" && level == "off" {
                "none".clone_into(&mut level);
            }
            if bh_types::Effort::from_name(&level).is_some()
                && !(level == "none" && reasoning["mandatory"] == true)
                && !levels.contains(&level)
            {
                levels.push(level);
            }
        }
        if !levels.is_empty() {
            return levels;
        }
    }
    let levels: &[&str] = match provider {
        "deepseek"
            if id.starts_with("deepseek-v4") || matches!(id, "deepseek-flash" | "deepseek-pro") =>
        {
            &["none", "low", "high", "max"]
        }
        "groq" if id == "qwen/qwen3.8-27b" => &["none", "low", "medium", "high"],
        "groq" if id.contains("muse-spark-open") => &["low", "medium", "high", "xhigh"],
        "groq" | "together" | "ollama" | "lmstudio"
            if id.contains("gpt-oss-") || id.starts_with("gpt-oss:") =>
        {
            &["low", "medium", "high"]
        }
        "xai" if id.starts_with("grok-4.3") => &["none", "low", "medium"],
        "xai" if id.starts_with("grok-4.5") => &["low", "medium", "high"],
        "xai" if id.starts_with("grok-4.6") || id.starts_with("grok-4.7") => {
            &["low", "medium", "high", "xhigh"]
        }
        "mistral" if id.starts_with("mistral-large-4") => &["low", "medium", "high"],
        "mistral" if id.starts_with("mistral-medium-3.5") => &["none", "high"],
        "mistral" if id.contains("glm-5.3") => &["low", "high", "max"],
        _ => &[],
    };
    levels.iter().map(|level| (*level).to_owned()).collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bh_provider::ProviderError;
    use bh_types::{
        AuthStyle, ErrorCode, ModelSource, Protocol, ProviderGroup, ProviderSpec, ReasoningStyle,
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::{ListedModel, list_models, lists_no_models};

    fn spec(base_url: &str, models: ModelSource, typed: &[&str]) -> ProviderSpec {
        ProviderSpec {
            id: "example".to_owned(),
            name: "Example".to_owned(),
            group: ProviderGroup::Gateway,
            base_url: base_url.to_owned(),
            protocol: Protocol::OpenAiChat,
            auth: AuthStyle::Bearer,
            extra_headers: Vec::new(),
            models,
            static_models: typed.iter().map(|id| (*id).to_owned()).collect(),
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

    async fn answer(status: &str, body: &str) -> String {
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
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

    async fn failure(status: &str, body: &str) -> ProviderError {
        let base = answer(status, body).await;
        list_models(&spec(&base, live(), &["typed-model"]), Some("sk-1"))
            .await
            .expect_err("a live list that fails is an error")
    }

    #[tokio::test]
    async fn vercel_lists_language_models_with_gateway_limits_and_capabilities() {
        let mut gateway = crate::presets::find("vercel").unwrap();
        assert_eq!(gateway.base_url, "https://ai-gateway.vercel.sh/v1");
        assert_eq!(gateway.env_var.as_deref(), Some("AI_GATEWAY_API_KEY"));
        assert_eq!(gateway.credential_key, "vercel");
        assert_eq!(gateway.auth, bh_types::AuthStyle::Bearer);
        assert_eq!(gateway.protocol, bh_types::Protocol::OpenAiChat);
        for key in [None, Some(" "), Some("bad\nkey")] {
            assert!(matches!(
                list_models(&gateway, key).await,
                Err(ProviderError::Auth { .. })
            ));
        }
        gateway.base_url = answer(
            "200 OK",
            r#"{"data":[
            {"id":"deepseek/deepseek-v4.1-flash","name":"DeepSeek V4.1 Flash","type":"language",
             "context_window":1048576,"max_tokens":32768,"supported_parameters":["tools"],
             "reasoning_options":[{"type":"toggle"},{"type":"effort","values":["none","low","high","max"]}],
             "modalities":{"input":["text","image"]}},
            {"id":"a","type":"evaluation"},{"id":"b","type":"extraction"},
            {"id":"c","type":"reranking"},{"id":"d","type":"speech"},{"id":"unknown"}
        ]}"#,
        )
        .await;
        let listed = list_models(&gateway, Some("test-key")).await.unwrap();
        assert_eq!(listed.len(), 1);
        let model = &listed[0];
        assert_eq!(model.id, "deepseek/deepseek-v4.1-flash");
        assert_eq!(model.label, "DeepSeek V4.1 Flash");
        assert_eq!(model.efforts, ["none", "low", "high", "max"]);
        assert_eq!(model.context_window, Some(1_048_576));
        assert_eq!(model.max_output, Some(32_768));
        assert_eq!(model.tools, Some(true));
        assert_eq!(model.vision, Some(true));
    }

    #[tokio::test]
    async fn a_live_list_is_read_from_the_spec_keys_and_ignores_typed_ids() {
        let base = answer("200 OK", r#"{"data":[{"id":"a-model","name":"A Model"}]}"#).await;
        let listed = list_models(&spec(&base, live(), &["typed-model"]), Some("sk-1"))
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
                tools: None,
                vision: None,
                price: None,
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
            "test",
        )
        .unwrap();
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

    #[test]
    fn a_gateway_marks_the_models_that_publish_tool_support_and_leaves_the_rest_unknown() {
        let body = serde_json::json!({
            "data": [
                {"id": "with-tools", "supported_parameters": ["tools", "temperature"]},
                {"id": "without-tools", "supported_parameters": ["temperature"]},
                {"id": "capability-false", "capabilities": {"tools": false}},
                {"id": "capability-true", "capabilities": {"tools": true}},
                {"id": "flat-flag", "tool_call": true},
                {"id": "plain"}
            ]
        });
        let listed = super::parse(
            &serde_json::to_vec(&body).unwrap(),
            "data",
            "id",
            None,
            None,
            false,
            "test",
        )
        .unwrap();
        let tools: Vec<(&str, Option<bool>)> = listed
            .iter()
            .map(|model| (model.id.as_str(), model.tools))
            .collect();
        assert_eq!(
            tools,
            [
                ("with-tools", Some(true)),
                ("without-tools", Some(false)),
                ("capability-false", Some(false)),
                ("capability-true", Some(true)),
                ("flat-flag", Some(true)),
                ("plain", None),
            ]
        );
    }

    #[test]
    fn a_listed_image_input_marks_the_model_as_vision_capable() {
        let body = serde_json::json!({
            "data": [
                {"id": "deepseek-v4", "modalities": {"input": ["text", "image/png"]}},
                {"id": "text-only", "modalities": {"input": ["text"]}},
                {"id": "openrouter", "architecture": {"input_modalities": ["text", "image"]}},
                {"id": "flat", "attachment": true},
                {"id": "flagged", "vision": true},
                {"id": "flagged-off", "vision": false},
                {"id": "plain"}
            ]
        });
        let listed = super::parse(
            &serde_json::to_vec(&body).unwrap(),
            "data",
            "id",
            None,
            None,
            false,
            "test",
        )
        .unwrap();
        let vision: Vec<(&str, Option<bool>)> = listed
            .iter()
            .map(|model| (model.id.as_str(), model.vision))
            .collect();
        assert_eq!(
            vision,
            [
                ("deepseek-v4", Some(true)),
                ("text-only", Some(false)),
                ("openrouter", Some(true)),
                ("flat", Some(true)),
                ("flagged", Some(true)),
                ("flagged-off", Some(false)),
                ("plain", None),
            ]
        );
    }

    #[test]
    fn a_typed_model_id_says_nothing_about_tool_support() {
        let typed = super::typed_models(&spec(
            "http://127.0.0.1:9/v1",
            ModelSource::Static,
            &["typed-model"],
        ));
        assert_eq!(typed[0].tools, None);
    }

    #[tokio::test]
    async fn a_refused_list_is_an_http_error_and_never_the_typed_ids() {
        let outage = failure("500 Internal Server Error", "").await;
        assert!(matches!(outage, ProviderError::Http { status: 500, .. }));
        assert!(outage.is_retryable());
        let unauthorized =
            failure("401 Unauthorized", r#"{"error":"bad key sk-abcdef0123"}"#).await;
        assert!(matches!(
            unauthorized,
            ProviderError::Http { status: 401, .. }
        ));
        assert_eq!(unauthorized.code(), ErrorCode::AuthInvalid);
        assert!(!unauthorized.is_retryable());
        assert!(!unauthorized.to_string().contains("sk-abcdef0123"));
        let forbidden = failure("403 Forbidden", "{}").await;
        assert_eq!(forbidden.code(), ErrorCode::PermissionDenied);
        assert!(!forbidden.is_retryable());
    }

    #[tokio::test]
    async fn an_unreadable_or_empty_list_is_an_error_of_its_own_kind() {
        let html = failure("200 OK", "<html></html>").await;
        assert!(matches!(html, ProviderError::Protocol { .. }));
        assert!(!html.is_retryable());
        assert!(!lists_no_models(&html));
        let unlisted = failure("200 OK", r#"{"models":[]}"#).await;
        assert!(matches!(unlisted, ProviderError::Protocol { .. }));
        let empty = failure("200 OK", r#"{"data":[]}"#).await;
        assert!(lists_no_models(&empty));
        assert!(!empty.is_retryable());
        let only_media = failure("200 OK", r#"{"data":[{"id":"text-embedding-3-small"}]}"#).await;
        assert!(lists_no_models(&only_media));
    }

    #[test]
    fn reasoning_scales_respect_explicit_support_and_provider_limits() {
        use serde_json::json;
        let router = json!({"reasoning":{"mandatory":true,"supported_efforts":["max","high","none","HIGH","unknown"]}});
        assert_eq!(
            super::efforts_of("openrouter", "model", &router),
            ["max", "high"]
        );
        let disabled = json!({"capabilities":{"reasoning":false}});
        assert_eq!(
            super::efforts_of("deepseek", "deepseek-flash", &disabled),
            ["none"]
        );
        for (provider, id, expected) in [
            ("deepseek", "deepseek-flash", "none low high max"),
            ("groq", "openai/gpt-oss-20b", "low medium high"),
            ("xai", "grok-4.6", "low medium high xhigh"),
            ("mistral", "mistral-medium-3.5", "none high"),
            ("vercel", "unknown", ""),
            ("groq", "unknown", ""),
        ] {
            assert_eq!(
                super::efforts_of(provider, id, &json!({})).join(" "),
                expected
            );
        }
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
                },
                {
                    "id": "flat-efforts",
                    "context_length": 1_048_576,
                    "max_output_tokens": 66_560,
                    "reasoning_efforts": ["off", "low", "high", "max"]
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
            "test",
        )
        .unwrap();
        assert_eq!(listed[0].context_window, Some(1_000_000));
        assert_eq!(listed[0].max_output, Some(131_072));
        assert_eq!(listed[0].efforts, ["low", "high", "max"]);
        assert_eq!(listed[1].context_window, Some(200_000));
        assert_eq!(listed[1].max_output, Some(8_192));
        assert_eq!(listed[1].efforts, Vec::<String>::new());
        assert_eq!(listed[2].context_window, Some(1_048_576));
        assert_eq!(listed[2].max_output, Some(66_560));
        assert_eq!(listed[2].efforts, ["low", "high", "max"]);
        assert_eq!(
            super::efforts_of("refuseless", "flat-efforts", &body["data"][2]),
            ["none", "low", "high", "max"]
        );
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
        let parse = |required, routable| {
            super::parse(&bytes, "data", "id", None, required, routable, "test").unwrap()
        };
        let chat = parse(Some("chat-completions"), false);
        let ids: Vec<&str> = chat.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, ["glm-5.3", "no-metadata"]);
        let messages = parse(Some("messages"), false);
        let ids: Vec<&str> = messages.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, ["claude-sonnet-5-5", "no-metadata"]);
        let unfiltered = parse(None, false);
        assert_eq!(unfiltered.len(), 5);
        let routable = parse(None, true);
        let ids: Vec<&str> = routable.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(
            ids,
            ["glm-5.3", "claude-sonnet-5-5", "gpt-6.1-sol", "no-metadata"]
        );
    }

    #[tokio::test]
    async fn a_static_source_returns_its_typed_ids_without_a_request() {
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
    async fn an_unreachable_host_is_a_retryable_transport_error_without_its_address() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let base = format!("http://{address}");
        drop(listener);
        let error = list_models(&spec(&base, live(), &["typed-model"]), Some("sk-1"))
            .await
            .expect_err("an unreachable host is an error");
        assert!(matches!(error, ProviderError::Transport { .. }));
        assert!(error.is_retryable());
        assert!(!error.to_string().contains(&address.to_string()));
    }

    #[tokio::test]
    async fn a_request_that_times_out_is_a_retryable_timeout() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/models", listener.local_addr().unwrap());
        let silent = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
            drop(socket);
        });
        let error = reqwest::Client::builder()
            .timeout(Duration::from_millis(100))
            .build()
            .unwrap()
            .get(url)
            .send()
            .await
            .expect_err("a silent server times out");
        let mapped = super::request_failure(error);
        assert!(matches!(mapped, ProviderError::Timeout { .. }));
        assert!(mapped.is_retryable());
        silent.abort();
    }
}
