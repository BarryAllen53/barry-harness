mod body;
mod chat_body;
mod chat_stream;
#[cfg(test)]
mod chat_tests;
#[cfg(test)]
mod chat_transport_tests;
mod responses_stream;
#[cfg(test)]
mod responses_tests;
mod stream;

use std::time::Duration;

use bh_provider::{
    CacheCapabilities, CacheMode, Provider, ProviderCapabilities, ProviderError, ProviderRequest,
    ProviderStream, ReasoningDisplay, RetryPolicy, TimeoutPhase,
    http::{
        bearer_header, client_builder, rate_limit_info, read_error_body, redact_exact,
        sensitive_header, transport, validate_base_url,
    },
    redact_secrets,
};
use bh_types::{Effort, ProviderKind, ReasoningStyle};
use futures_util::{StreamExt, future::BoxFuture};
use reqwest::{
    RequestBuilder, Response, Url,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue},
};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
const RESERVED_HEADERS: [&str; 13] = [
    "authorization",
    "content-type",
    "accept",
    "content-length",
    "host",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "te",
    "trailer",
    "upgrade",
    "proxy-authorization",
    "proxy-connection",
];
const FORWARDED_PREFIX: &str = "x-forwarded-";

#[derive(Clone)]
pub enum OpenAiAuth {
    ApiKey(String),
    Header { name: String, key: String },
    None,
}

impl std::fmt::Debug for OpenAiAuth {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ApiKey(_) => formatter
                .debug_tuple("ApiKey")
                .field(&"<redacted>")
                .finish(),
            Self::Header { name, .. } => formatter
                .debug_struct("Header")
                .field("name", name)
                .field("key", &"<redacted>")
                .finish(),
            Self::None => formatter.write_str("None"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenAiProtocol {
    Chat,
    #[default]
    Responses,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TokenLimitField {
    #[default]
    MaxTokens,
    MaxCompletionTokens,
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
pub struct OpenAiConfig {
    pub base_url: String,
    pub protocol: OpenAiProtocol,
    pub auth: OpenAiAuth,
    pub extra_headers: Vec<(String, String)>,
    pub reasoning: ReasoningStyle,
    pub reasoning_delta_fields: Vec<String>,
    pub token_limit: TokenLimitField,
    pub kind: ProviderKind,
    pub origin: Option<String>,
    pub capabilities_override: Option<ProviderCapabilities>,
    pub retry: RetryPolicy,
    pub timeouts: Timeouts,
}

impl std::fmt::Debug for OpenAiConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OpenAiConfig")
            .field("base_url", &self.base_url)
            .field("protocol", &self.protocol)
            .field("auth", &self.auth)
            .field(
                "extra_headers",
                &self
                    .extra_headers
                    .iter()
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>(),
            )
            .field("reasoning", &self.reasoning)
            .field("reasoning_delta_fields", &self.reasoning_delta_fields)
            .field("token_limit", &self.token_limit)
            .field("kind", &self.kind)
            .field("origin", &self.origin)
            .field("capabilities_override", &self.capabilities_override)
            .field("retry", &self.retry)
            .field("timeouts", &self.timeouts)
            .finish()
    }
}

impl OpenAiConfig {
    pub fn api_key(key: &str) -> Self {
        Self::with_auth(DEFAULT_BASE_URL, OpenAiAuth::ApiKey(key.to_owned()))
    }

    fn with_auth(base_url: &str, auth: OpenAiAuth) -> Self {
        Self {
            base_url: base_url.to_owned(),
            protocol: OpenAiProtocol::default(),
            auth,
            extra_headers: Vec::new(),
            reasoning: ReasoningStyle::default(),
            reasoning_delta_fields: Vec::new(),
            token_limit: TokenLimitField::default(),
            kind: ProviderKind::OpenAi,
            origin: None,
            capabilities_override: None,
            retry: RetryPolicy::default(),
            timeouts: Timeouts::default(),
        }
    }
}

enum Credential {
    Bearer(String),
    Header { name: HeaderName, key: String },
    None,
}

impl Credential {
    fn secret(&self) -> Option<&str> {
        match self {
            Self::Bearer(key) | Self::Header { key, .. } => Some(key),
            Self::None => None,
        }
    }
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bearer(_) => formatter
                .debug_tuple("Bearer")
                .field(&"<redacted>")
                .finish(),
            Self::Header { name, .. } => formatter
                .debug_struct("Header")
                .field("name", name)
                .field("key", &"<redacted>")
                .finish(),
            Self::None => formatter.write_str("None"),
        }
    }
}

pub struct OpenAiProvider {
    responses: bh_provider::SessionSlot<String>,
    http: reqwest::Client,
    endpoint: Url,
    protocol: OpenAiProtocol,
    credential: Credential,
    extra_headers: HeaderMap,
    reasoning: ReasoningStyle,
    reasoning_delta_fields: Vec<String>,
    token_limit: TokenLimitField,
    kind: ProviderKind,
    origin: Option<String>,
    capabilities_override: Option<ProviderCapabilities>,
    retry: RetryPolicy,
    timeouts: Timeouts,
}

impl std::fmt::Debug for OpenAiProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OpenAiProvider")
            .field("endpoint", &self.endpoint.as_str())
            .field("protocol", &self.protocol)
            .field("credential", &self.credential)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl OpenAiProvider {
    pub fn new(config: &OpenAiConfig) -> Result<Self, ProviderError> {
        let path = match (config.protocol, &config.auth) {
            (OpenAiProtocol::Chat, _) => "chat/completions",
            (OpenAiProtocol::Responses, _) => "responses",
        };
        chat_body::check_reasoning(&config.reasoning)?;
        let credential = credential(&config.auth)?;
        let extra_headers = extra_headers(&config.extra_headers, &credential)?;
        let endpoint = endpoint(&config.base_url, path)?;
        if config
            .origin
            .as_deref()
            .is_some_and(|origin| origin != endpoint.origin().ascii_serialization())
        {
            return Err(invalid(
                "configured reasoning origin does not match the endpoint".to_owned(),
            ));
        }
        let origin = Some(endpoint.as_str().to_owned());
        let http = client_builder(&endpoint, config.timeouts.connect)
            .build()
            .map_err(transport)?;
        Ok(Self {
            responses: bh_provider::SessionSlot::default(),
            http,
            endpoint,
            protocol: config.protocol,
            credential,
            extra_headers,
            reasoning: config.reasoning.clone(),
            reasoning_delta_fields: config.reasoning_delta_fields.clone(),
            token_limit: config.token_limit,
            kind: config.kind,
            origin,
            capabilities_override: config.capabilities_override.clone(),
            retry: config.retry,
            timeouts: config.timeouts,
        })
    }

    async fn attempt(
        &self,
        body: Vec<u8>,
        first_event: Duration,
    ) -> Result<(Response, tokio::time::Instant), ProviderError> {
        let deadline = stream::deadline_after(first_event);
        let response = tokio::time::timeout_at(deadline, self.send(body))
            .await
            .map_err(|_| ProviderError::Timeout {
                phase: TimeoutPhase::FirstEvent,
            })??;
        Ok((response, deadline))
    }

    async fn send(&self, body: Vec<u8>) -> Result<Response, ProviderError> {
        let request = self
            .http
            .post(self.endpoint.clone())
            .headers(self.extra_headers.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "text/event-stream")
            .body(body);
        let response = self.authorize(request)?.send().await.map_err(transport)?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let request_id = response
            .headers()
            .get("x-request-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(bh_provider::parse_retry_after);
        let rate_limit = rate_limit_info(response.headers());
        let body = self
            .redactor()
            .exact(&String::from_utf8_lossy(&read_error_body(response).await));
        Err(
            ProviderError::http(status.as_u16(), body.as_bytes(), request_id, retry_after)
                .with_rate_limit(rate_limit),
        )
    }

    fn authorize(&self, request: RequestBuilder) -> Result<RequestBuilder, ProviderError> {
        Ok(match &self.credential {
            Credential::Bearer(key) => request.header(AUTHORIZATION, bearer_header(key)?),
            Credential::Header { name, key } => request.header(name, sensitive_header(key)?),
            Credential::None => request,
        })
    }

    fn redactor(&self) -> Redactor {
        Redactor(self.credential.secret().map(str::to_owned))
    }

    fn encode(&self, request: &ProviderRequest) -> Result<Vec<u8>, ProviderError> {
        match self.protocol {
            OpenAiProtocol::Responses => body::encode(request, self.kind, self.origin.as_deref()),
            OpenAiProtocol::Chat => chat_body::encode(
                request,
                &self.reasoning,
                self.token_limit,
                self.kind,
                self.origin.as_deref(),
                &self.reasoning_delta_fields,
            ),
        }
    }
}

fn invalid(reason: String) -> ProviderError {
    ProviderError::InvalidRequest { reason }
}

fn credential(auth: &OpenAiAuth) -> Result<Credential, ProviderError> {
    Ok(match auth {
        OpenAiAuth::ApiKey(key) => Credential::Bearer(key.clone()),
        OpenAiAuth::Header { name, key } => {
            let header_name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| invalid(format!("auth header name {name:?} is not valid")))?;
            if is_reserved(&header_name) {
                return Err(invalid(format!(
                    "auth header {name:?} would replace a header the adapter or the HTTP client sets"
                )));
            }
            Credential::Header {
                name: header_name,
                key: key.clone(),
            }
        }
        OpenAiAuth::None => Credential::None,
    })
}

fn extra_headers(
    configured: &[(String, String)],
    credential: &Credential,
) -> Result<HeaderMap, ProviderError> {
    let mut reserved = Vec::new();
    match credential {
        Credential::Header { name, .. } => reserved.push(name.clone()),
        Credential::Bearer(_) | Credential::None => {}
    }
    let mut headers = HeaderMap::with_capacity(configured.len());
    for (name, value) in configured {
        let header_name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| invalid(format!("extra header name {name:?} is not valid")))?;
        if is_reserved(&header_name) || reserved.contains(&header_name) {
            return Err(invalid(format!(
                "extra header {name:?} would replace a header the adapter sets"
            )));
        }
        let header_value = HeaderValue::from_str(value)
            .map_err(|_| invalid(format!("extra header {name:?} has an invalid value")))?;
        headers.append(header_name, header_value);
    }
    Ok(headers)
}

fn is_reserved(name: &HeaderName) -> bool {
    RESERVED_HEADERS.contains(&name.as_str()) || name.as_str().starts_with(FORWARDED_PREFIX)
}

impl Provider for OpenAiProvider {
    fn supports_isolated_review(&self) -> bool {
        true
    }

    fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn capabilities(&self, model: &str) -> ProviderCapabilities {
        let modelled = match self.protocol {
            OpenAiProtocol::Responses => capabilities_for(model),
            OpenAiProtocol::Chat => chat_capabilities(model, &self.reasoning),
        };
        let mut modelled = modelled;
        if self.kind == ProviderKind::Compatible
            && matches!(
                self.endpoint.host_str(),
                Some(
                    "api.deepseek.com"
                        | "api.groq.com"
                        | "api.together.xyz"
                        | "api.together.ai"
                        | "localhost"
                        | "127.0.0.1"
                        | "[::1]"
                )
            )
        {
            modelled.cache.mode = CacheMode::ProviderManaged;
        }
        let modelled = if self.kind == ProviderKind::Compatible {
            ProviderCapabilities {
                tools: true,
                ..modelled
            }
        } else {
            modelled
        };
        match &self.capabilities_override {
            Some(capabilities) => ProviderCapabilities {
                tools: modelled.tools,
                cache: modelled.cache,
                ..capabilities.clone()
            },
            None => modelled,
        }
    }

    fn stream(
        &self,
        request: ProviderRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
        Box::pin(async move {
            let chain = request.cache.chain.filter(|_| {
                self.kind == ProviderKind::OpenAi
                    && self.protocol == OpenAiProtocol::Responses
                    && request.cache.enabled
                    && request.cache.stored_continuation
            });
            let previous = self.responses.take(chain);
            let body = if let Some(id) = previous.as_deref() {
                body::continued(&request, self.kind, self.origin.as_deref(), Some(id))?
            } else {
                self.encode(&request)?
            };
            let first = bh_provider::retry(&self.retry, &cancel, || {
                self.attempt(body.clone(), self.timeouts.first_event)
            })
            .await;
            let (response, first_event) = match first {
                Err(ProviderError::Http {
                    status: 400 | 404,
                    body_excerpt,
                    ..
                }) if previous.is_some()
                    && (body_excerpt.contains("previous_response")
                        || body_excerpt.contains("previous response")) =>
                {
                    let full = self.encode(&request)?;
                    bh_provider::retry(&self.retry, &cancel, || {
                        self.attempt(full.clone(), self.timeouts.first_event)
                    })
                    .await?
                }
                other => other?,
            };
            let chunks = response
                .bytes_stream()
                .map(|chunk| chunk.map_err(transport));
            let deadlines = stream::Deadlines {
                first_event,
                idle: self.timeouts.idle,
            };
            let events = match self.protocol {
                OpenAiProtocol::Responses => stream::provider_events(
                    chunks,
                    responses_stream::ResponsesDecoder::new(
                        &request.model,
                        self.kind,
                        self.origin.as_deref(),
                    ),
                    cancel,
                    deadlines,
                ),
                OpenAiProtocol::Chat => stream::provider_events(
                    chunks,
                    chat_stream::ChatDecoder::new(
                        request.model,
                        self.reasoning_delta_fields.clone(),
                        self.kind,
                        self.origin.clone(),
                    ),
                    cancel,
                    deadlines,
                ),
            };
            let redactor = self.redactor();
            Ok(self.responses.track(
                chain,
                events
                    .map(move |item| item.map_err(|error| redactor.stream_error(error)))
                    .boxed(),
            ))
        })
    }
}

struct Redactor(Option<String>);

impl Redactor {
    fn exact(&self, text: &str) -> String {
        self.0
            .as_deref()
            .map_or_else(|| text.to_owned(), |secret| redact_exact(text, secret))
    }

    fn stream_error(&self, error: ProviderError) -> ProviderError {
        match error {
            ProviderError::Stream { kind, message } => ProviderError::Stream {
                kind: redact_secrets(&self.exact(&kind)),
                message: redact_secrets(&self.exact(&message)),
            },
            other => other,
        }
    }
}

fn known_tools(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.starts_with("gpt-4")
        || model.starts_with("gpt-5")
        || model.starts_with("gpt-3.5")
        || model.starts_with("chatgpt-4")
        || model.starts_with("o3")
        || model.starts_with("o4")
}

pub fn reasoning_levels(model: &str) -> &'static [Effort] {
    use Effort::{High, Low, Max, Medium, Minimal, Xhigh};
    if model.starts_with("gpt-6.3-astra") {
        &[Low, Medium, High, Xhigh, Max]
    } else if model.starts_with("gpt-6")
        || model.contains("codex-max")
        || model.starts_with("gpt-5.3-codex")
    {
        &[Low, Medium, High, Xhigh]
    } else if model.starts_with("gpt-5.2-pro")
        || model.starts_with("gpt-5.4-pro")
        || model.starts_with("gpt-5.5-pro")
    {
        &[Medium, High, Xhigh]
    } else if model.starts_with("gpt-5.2-codex") {
        &[Low, Medium, High, Xhigh]
    } else if model.starts_with("gpt-5.2")
        || model.starts_with("gpt-5.4")
        || model.starts_with("gpt-5.5")
    {
        &[Effort::None, Low, Medium, High, Xhigh]
    } else if model.starts_with("gpt-5-pro") || model.starts_with("o3-pro") {
        &[High]
    } else if model.starts_with("gpt-5-codex")
        || model.starts_with("gpt-5.1-codex")
        || model.starts_with("o3")
        || model.starts_with("o4")
        || model.starts_with("o1")
    {
        &[Low, Medium, High]
    } else if model == "gpt-5"
        || model.starts_with("gpt-5-mini")
        || model.starts_with("gpt-5-nano")
        || model.starts_with("gpt-5-2025")
    {
        &[Minimal, Low, Medium, High]
    } else if model.starts_with("gpt-4") || model.starts_with("gpt-3") {
        &[Effort::None]
    } else {
        &[Effort::None, Low, Medium, High]
    }
}

pub fn capabilities_for(model: &str) -> ProviderCapabilities {
    let known = model.starts_with("gpt-5") || model.starts_with("gpt-4.1");
    let vision = known_vision(model);
    let context_window = if model.starts_with("gpt-5") {
        Some(400_000)
    } else if model.starts_with("gpt-4.1") {
        Some(1_047_576)
    } else {
        None
    };
    ProviderCapabilities {
        context_window,
        max_output_tokens: if known { 128_000 } else { 16_384 },
        efforts: reasoning_levels(model).to_vec(),
        reasoning_display: vec![ReasoningDisplay::Summarized, ReasoningDisplay::Omitted],
        tools: known_tools(model),
        parallel_tool_calls: true,
        vision_input: vision,
        cache: CacheCapabilities {
            mode: CacheMode::AutomaticPrefixWithKey,
            max_breakpoints: 0,
            min_prefix_tokens: 1_024,
            ttls: Vec::new(),
            lookback_blocks: 0,
        },
        streaming_tool_args: false,
    }
}

fn known_vision(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.starts_with("gpt-4")
        || model.starts_with("gpt-5")
        || model.starts_with("chatgpt-4")
        || model.starts_with("o3")
        || model.starts_with("o4")
        || model.contains("vision")
        || model.contains("-vl")
}

fn chat_capabilities(model: &str, reasoning: &ReasoningStyle) -> ProviderCapabilities {
    let base = capabilities_for(model);
    let efforts = match reasoning {
        ReasoningStyle::None => vec![Effort::None],
        ReasoningStyle::EffortField(_)
        | ReasoningStyle::NestedEffort(_)
        | ReasoningStyle::ThinkingToggle(_) => base.efforts,
    };
    ProviderCapabilities {
        efforts,
        parallel_tool_calls: true,
        vision_input: base.vision_input,
        streaming_tool_args: false,
        ..base
    }
}

fn endpoint(base_url: &str, path: &str) -> Result<Url, ProviderError> {
    let base = validate_base_url(base_url)?;
    Url::parse(&format!("{}/{path}", base.as_str().trim_end_matches('/')))
        .map_err(|error| invalid(format!("base URL cannot be joined: {error}")))
}
