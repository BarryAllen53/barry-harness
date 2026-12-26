mod stream;

#[cfg(test)]
mod encode_tests;

use std::{sync::Arc, time::Duration};

use bh_provider::{
    CacheCapabilities, CacheMode, Provider, ProviderCapabilities, ProviderError, ProviderRequest,
    ProviderStream, ReasoningDisplay, RetryPolicy, TimeoutPhase,
    http::{
        bearer_header, client_builder, rate_limit_info, read_error_body, read_limited,
        redact_exact, sensitive_header, transport, validate_base_url,
    },
    redact_secrets,
};
use bh_types::{Effort, ProviderKind};
use futures_util::{StreamExt, future::BoxFuture};
use reqwest::{
    Response, Url,
    header::{ACCEPT, CONTENT_TYPE, HeaderValue},
};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

pub const API_BASE_URL: &str = "https://generativelanguage.googleapis.com";
pub const CLOUD_CODE_BASE_URL: &str = "https://cloudcode-pa.googleapis.com";
const SETUP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const SETUP_BODY_LIMIT: usize = 65_536;
const LOGGED_BODY_CHARACTERS: usize = 300;
pub(crate) const SIGNATURE_SEPARATOR: char = '\u{1}';

#[derive(Clone)]
pub enum GeminiAuth {
    ApiKey(String),
    Google {
        access_token: String,
        project: Option<String>,
    },
}

impl std::fmt::Debug for GeminiAuth {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ApiKey(_) => formatter
                .debug_tuple("ApiKey")
                .field(&"<redacted>")
                .finish(),
            Self::Google { project, .. } => formatter
                .debug_struct("Google")
                .field("access_token", &"<redacted>")
                .field("project", project)
                .finish(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    pub connect: Duration,
    pub first_event: Duration,
    pub idle: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            first_event: Duration::from_secs(60),
            idle: Duration::from_secs(90),
        }
    }
}

#[derive(Clone)]
pub struct GeminiConfig {
    pub base_url: String,
    pub auth: GeminiAuth,
    pub retry: RetryPolicy,
    pub timeouts: Timeouts,
}

impl std::fmt::Debug for GeminiConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GeminiConfig")
            .field("base_url", &self.base_url)
            .field("auth", &self.auth)
            .field("retry", &self.retry)
            .field("timeouts", &self.timeouts)
            .finish()
    }
}

impl GeminiConfig {
    pub fn api_key(key: &str) -> Self {
        Self {
            base_url: API_BASE_URL.to_owned(),
            auth: GeminiAuth::ApiKey(key.to_owned()),
            retry: RetryPolicy::default(),
            timeouts: Timeouts::default(),
        }
    }

    pub fn google(access_token: &str) -> Self {
        Self {
            base_url: CLOUD_CODE_BASE_URL.to_owned(),
            auth: GeminiAuth::Google {
                access_token: access_token.to_owned(),
                project: None,
            },
            retry: RetryPolicy::default(),
            timeouts: Timeouts::default(),
        }
    }
}

pub struct GeminiProvider {
    http: reqwest::Client,
    base: Url,
    auth: GeminiAuth,
    retry: RetryPolicy,
    timeouts: Timeouts,
    project: Arc<Mutex<Option<String>>>,
}

impl std::fmt::Debug for GeminiProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GeminiProvider")
            .field("base", &self.base.as_str())
            .finish_non_exhaustive()
    }
}

impl GeminiProvider {
    pub fn new(config: &GeminiConfig) -> Result<Self, ProviderError> {
        let base = validate_base_url(&config.base_url)?;
        let http = client_builder(&base, config.timeouts.connect)
            .build()
            .map_err(transport)?;
        let project = match &config.auth {
            GeminiAuth::Google { project, .. } => project.clone(),
            GeminiAuth::ApiKey(_) => None,
        };
        Ok(Self {
            http,
            base,
            auth: config.auth.clone(),
            retry: config.retry,
            timeouts: config.timeouts,
            project: Arc::new(Mutex::new(project)),
        })
    }

    fn stream_url(&self, model: &str) -> Result<Url, ProviderError> {
        self.base
            .join(&format!(
                "v1beta/models/{model}:streamGenerateContent?alt=sse"
            ))
            .map_err(|error| ProviderError::InvalidRequest {
                reason: format!("the model name cannot form a url: {error}"),
            })
    }

    fn internal_url(&self, method: &str) -> Result<Url, ProviderError> {
        self.base
            .join(&format!("/v1internal:{method}"))
            .map_err(|error| ProviderError::InvalidRequest {
                reason: format!("the base url cannot form a request: {error}"),
            })
    }

    async fn project(&self) -> Result<String, ProviderError> {
        if let Some(project) = self.project.lock().await.clone() {
            return Ok(project);
        }
        let authorization = match &self.auth {
            GeminiAuth::Google { access_token, .. } => bearer_header(access_token)?,
            GeminiAuth::ApiKey(_) => {
                return Err(ProviderError::InvalidRequest {
                    reason: "a google sign-in is required for the cloud code endpoint".to_owned(),
                });
            }
        };
        let mut project = self.load_project(&authorization).await;
        if project.is_none() {
            tracing::warn!("loadCodeAssist returned no project, trying onboardUser");
            self.onboard(&authorization).await;
            project = self.load_project(&authorization).await;
        }
        let Some(project) = project else {
            return Err(ProviderError::Protocol {
                message: "google refused code assist for this account (the sign-in client is marked unsupported or has no project). add a gemini api key from google ai studio in settings, or use a cloud project with code assist enabled.".to_owned(),
            });
        };
        *self.project.lock().await = Some(project.clone());
        Ok(project)
    }

    async fn load_project(&self, authorization: &HeaderValue) -> Option<String> {
        let url = self.internal_url("loadCodeAssist").ok()?;
        let response = self
            .http
            .post(url)
            .header("authorization", authorization.clone())
            .header(CONTENT_TYPE, "application/json")
            .body(r#"{"metadata":{"pluginType":"GEMINI"}}"#)
            .timeout(SETUP_REQUEST_TIMEOUT)
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(error = %transport(error), "loadCodeAssist could not be reached");
                return None;
            }
        };
        let status = response.status();
        if !status.is_success() {
            let body = read_error_body(response).await;
            tracing::warn!(%status, body = %self.loggable(&body), "loadCodeAssist failed");
            return None;
        }
        let body = read_limited(response, SETUP_BODY_LIMIT, SETUP_REQUEST_TIMEOUT).await;
        let parsed: Value = serde_json::from_slice(&body).ok()?;
        parsed.get("cloudaicompanionProject").and_then(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .or_else(|| value.get("id").and_then(Value::as_str).map(str::to_owned))
        })
    }

    async fn onboard(&self, authorization: &HeaderValue) {
        let Ok(url) = self.internal_url("onboardUser") else {
            return;
        };
        let response = self
            .http
            .post(url)
            .header("authorization", authorization.clone())
            .header(CONTENT_TYPE, "application/json")
            .body("{}")
            .timeout(SETUP_REQUEST_TIMEOUT)
            .send()
            .await;
        match response {
            Ok(response) => {
                let status = response.status();
                let body = read_error_body(response).await;
                tracing::warn!(%status, body = %self.loggable(&body), "onboardUser answered");
            }
            Err(error) => {
                tracing::warn!(error = %transport(error), "onboardUser could not be reached");
            }
        }
    }

    fn loggable(&self, body: &[u8]) -> String {
        let text = String::from_utf8_lossy(body);
        let text = match &self.auth {
            GeminiAuth::Google { access_token, .. } => redact_exact(&text, access_token),
            GeminiAuth::ApiKey(key) => redact_exact(&text, key),
        };
        redact_secrets(&text)
            .chars()
            .take(LOGGED_BODY_CHARACTERS)
            .collect()
    }

    async fn attempt(
        &self,
        body: Vec<u8>,
        url: Url,
        api_key: Option<&str>,
        first_event: Duration,
    ) -> Result<(Response, tokio::time::Instant), ProviderError> {
        let deadline = stream::deadline_after(first_event);
        let response = tokio::time::timeout_at(deadline, async {
            let mut request = self
                .http
                .post(url)
                .header(CONTENT_TYPE, "application/json")
                .header(ACCEPT, "text/event-stream")
                .body(body);
            if let Some(key) = api_key {
                request = request.header("x-goog-api-key", sensitive_header(key)?);
            } else if let GeminiAuth::Google { access_token, .. } = &self.auth {
                request = request.header("authorization", bearer_header(access_token)?);
            }
            let response = request.send().await.map_err(transport)?;
            let status = response.status();
            if status.is_success() {
                return Ok(response);
            }
            let rate_limit = rate_limit_info(response.headers());
            let body = read_error_body(response).await;
            Err(ProviderError::http(status.as_u16(), &body, None, None).with_rate_limit(rate_limit))
        })
        .await
        .map_err(|_| ProviderError::Timeout {
            phase: TimeoutPhase::FirstEvent,
        })??;
        Ok((response, deadline))
    }
}

impl Provider for GeminiProvider {
    fn supports_isolated_review(&self) -> bool {
        true
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::Gemini
    }

    fn capabilities(&self, model: &str) -> ProviderCapabilities {
        capabilities_for(model)
    }

    fn stream(
        &self,
        request: ProviderRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
        Box::pin(async move {
            let payload = match &self.auth {
                GeminiAuth::ApiKey(_) => encode(&request),
                GeminiAuth::Google { .. } => {
                    let project = self.project().await?;
                    encode_cloud(&request, &project)
                }
            };
            let body =
                serde_json::to_vec(&payload).map_err(|error| ProviderError::InvalidRequest {
                    reason: format!("the request body could not be encoded: {error}"),
                })?;
            let api_key = match &self.auth {
                GeminiAuth::ApiKey(key) => Some(key.clone()),
                GeminiAuth::Google { .. } => None,
            };
            let url = match &self.auth {
                GeminiAuth::ApiKey(_) => self.stream_url(&request.model)?,
                GeminiAuth::Google { .. } => {
                    let mut url = self.internal_url("streamGenerateContent")?;
                    url.set_query(Some("alt=sse"));
                    url
                }
            };
            let (response, first_event) = bh_provider::retry(&self.retry, &cancel, || {
                self.attempt(
                    body.clone(),
                    url.clone(),
                    api_key.as_deref(),
                    self.timeouts.first_event,
                )
            })
            .await?;
            let chunks = response
                .bytes_stream()
                .map(|chunk| chunk.map_err(transport));
            Ok(stream::provider_events(
                chunks,
                cancel,
                stream::Deadlines {
                    first_event,
                    idle: self.timeouts.idle,
                },
                request.model.clone(),
            ))
        })
    }
}

fn thinking_config(request: &ProviderRequest) -> Option<Value> {
    let model = request.model.trim_start_matches("models/");
    let effort = request.reasoning.effort;
    let mut config =
        json!({"includeThoughts": request.reasoning.display == ReasoningDisplay::Summarized});
    if model.starts_with("gemini-2.5-") {
        let budget = match effort {
            Effort::None if model.starts_with("gemini-2.5-pro") => -1,
            Effort::None => 0,
            Effort::Minimal | Effort::Low => 1024,
            Effort::Medium => 4096,
            Effort::High | Effort::Xhigh | Effort::Max => 8192,
        };
        config["thinkingBudget"] = json!(budget);
    } else if model.starts_with("gemini-3")
        || model.starts_with("gemini-4")
        || model.starts_with("gemini-helium")
    {
        let level = effort.clamp_to(thinking_levels(model));
        config["thinkingLevel"] = json!(level.name());
    } else {
        return None;
    }
    Some(config)
}

fn encode(request: &ProviderRequest) -> Value {
    let mut payload = json!({
        "contents": contents(request),
        "generationConfig": {
            "maxOutputTokens": request.max_output_tokens,
        },
    });
    if let Some(config) = thinking_config(request) {
        payload["generationConfig"]["thinkingConfig"] = config;
    }
    let system = system_text(request);
    if !system.is_empty() {
        payload["systemInstruction"] = json!({ "parts": [{ "text": system }] });
    }
    if !request.tools.is_empty() {
        payload["tools"] = json!([{ "functionDeclarations": declarations(request) }]);
    }
    payload
}

fn declarations(request: &ProviderRequest) -> Vec<Value> {
    request
        .tools
        .iter()
        .map(|tool| {
            let schema = serde_json::from_str::<Value>(tool.input_schema.get())
                .unwrap_or_else(|_| json!({ "type": "object" }));
            json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": gemini_schema(&schema),
            })
        })
        .collect()
}

fn gemini_schema(value: &Value) -> Value {
    let Some(object) = value.as_object() else {
        return Value::Null;
    };
    let mut mapped = serde_json::Map::new();
    for (key, value) in object {
        match key.as_str() {
            "type" | "format" | "title" | "description" | "nullable" | "enum" | "required"
            | "minItems" | "maxItems" | "minimum" | "maximum" | "minLength" | "maxLength"
            | "pattern" | "default" | "example" | "propertyOrdering" => {
                mapped.insert(key.clone(), value.clone());
            }
            "items" => {
                mapped.insert(key.clone(), gemini_schema(value));
            }
            "properties" => {
                let Some(properties) = value.as_object() else {
                    continue;
                };
                let mut fields = serde_json::Map::new();
                for (name, schema) in properties {
                    fields.insert(name.clone(), gemini_schema(schema));
                }
                mapped.insert(key.clone(), Value::Object(fields));
            }
            "anyOf" => {
                let Some(options) = value.as_array() else {
                    continue;
                };
                let options: Vec<Value> = options.iter().map(gemini_schema).collect();
                mapped.insert(key.clone(), Value::Array(options));
            }
            _ => {}
        }
    }
    Value::Object(mapped)
}

fn encode_cloud(request: &ProviderRequest, project: &str) -> Value {
    json!({
        "model": request.model,
        "project": project,
        "request": encode(request),
    })
}

fn contents(request: &ProviderRequest) -> Vec<Value> {
    let mut names: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    let mut contents = Vec::new();
    for message in &request.messages {
        let mut parts = Vec::new();
        for block in &message.blocks {
            match block {
                bh_types::ContentBlock::Text(text) => parts.push(json!({ "text": text.text })),
                bh_types::ContentBlock::ToolUse(call) => {
                    names.insert(call.call_id.as_str(), call.name.as_str());
                    let mut part = json!({
                        "functionCall": {
                            "name": call.name,
                            "args": arguments(call),
                        },
                    });
                    if let Some(signature) = replayable_signature(call, &request.model) {
                        part["thoughtSignature"] = json!(signature);
                    }
                    parts.push(part);
                }
                bh_types::ContentBlock::ToolResult(result) => {
                    let Some(name) = names.get(result.call_id.as_str()) else {
                        continue;
                    };
                    let media: Vec<Value> = result
                        .content
                        .iter()
                        .filter_map(|part| match part {
                            bh_types::ToolResultPart::Image(image)
                            | bh_types::ToolResultPart::Media(image) => Some(json!({
                                "inlineData": {
                                    "mimeType": image.media_type,
                                    "data": image.data,
                                },
                            })),
                            bh_types::ToolResultPart::Text { .. } => None,
                        })
                        .collect();
                    let mut function_response = json!({
                        "name": name,
                        "response": response_body(result),
                    });
                    if !media.is_empty() {
                        function_response["parts"] = Value::Array(media);
                    }
                    parts.push(json!({ "functionResponse": function_response }));
                }
                bh_types::ContentBlock::Image(image) => parts.push(json!({
                    "inlineData": {
                        "mimeType": image.media_type,
                        "data": image.data,
                    },
                })),
                bh_types::ContentBlock::Reasoning(_) => {}
            }
        }
        if parts.is_empty() {
            continue;
        }
        let role = match message.role {
            bh_types::Role::User => "user",
            bh_types::Role::Assistant => "model",
        };
        contents.push(json!({ "role": role, "parts": parts }));
    }
    contents
}

fn arguments(call: &bh_types::ToolUseBlock) -> Value {
    serde_json::from_str(call.arguments.as_str()).unwrap_or_else(|_| json!({}))
}

fn replayable_signature<'a>(call: &'a bh_types::ToolUseBlock, model: &str) -> Option<&'a str> {
    let stored = call.provider_item_id.as_deref()?;
    let (origin, signature) = stored.split_once(SIGNATURE_SEPARATOR)?;
    (origin == model).then_some(signature)
}

fn response_body(result: &bh_types::ToolResultBlock) -> Value {
    let text = result
        .content
        .iter()
        .map(|part| match part {
            bh_types::ToolResultPart::Text { text } => text.as_str(),
            bh_types::ToolResultPart::Image(_) => "[an image is attached to this result]",
            bh_types::ToolResultPart::Media(_) => "[a media file is attached to this result]",
        })
        .collect::<Vec<_>>()
        .join("\n");
    if result.is_error {
        json!({ "error": text })
    } else {
        json!({ "result": text })
    }
}

fn system_text(request: &ProviderRequest) -> String {
    request
        .system
        .segments
        .iter()
        .map(|segment| segment.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn thinking_levels(model: &str) -> &'static [Effort] {
    use Effort::{High, Low, Medium, Minimal, Xhigh};
    if model.starts_with("gemini-3-pro") {
        &[Low, High]
    } else if model.starts_with("gemini-helium") {
        &[Minimal, Low, Medium, High, Xhigh]
    } else if model.starts_with("gemini-4-neon") || model.starts_with("gemini-4-hydrogen") {
        &[Low, Medium, High, Xhigh]
    } else if model.starts_with("gemini-3.1-flash-lite-image") {
        &[Minimal, High]
    } else if model.starts_with("gemini-3")
        && !model.contains("-pro")
        && !model.starts_with("gemini-3.8-")
    {
        &[Minimal, Low, Medium, High]
    } else if model.starts_with("gemini-3")
        || model.starts_with("gemini-4")
        || model.starts_with("gemini-2.5-pro")
    {
        &[Low, Medium, High]
    } else if model.starts_with("gemini-2.5-") {
        &[Effort::None, Low, Medium, High]
    } else {
        &[Effort::None]
    }
}

pub fn capabilities_for(model: &str) -> ProviderCapabilities {
    let known = model.starts_with("gemini-");
    ProviderCapabilities {
        context_window: if known { Some(1_000_000) } else { None },
        max_output_tokens: if known { 65_536 } else { 8_192 },
        efforts: thinking_levels(model.trim_start_matches("models/")).to_vec(),
        reasoning_display: vec![ReasoningDisplay::Summarized, ReasoningDisplay::Omitted],
        tools: known,
        parallel_tool_calls: true,
        vision_input: known,
        cache: CacheCapabilities {
            mode: CacheMode::ProviderManaged,
            max_breakpoints: 0,
            min_prefix_tokens: 1_024,
            ttls: Vec::new(),
            lookback_blocks: 0,
        },
        streaming_tool_args: false,
    }
}
