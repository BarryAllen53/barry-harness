mod assembler;
mod body;
mod cache_plan;
mod capabilities;
mod stream;

use std::time::Duration;

use bh_provider::{
    ApiKey, Provider, ProviderCapabilities, ProviderError, ProviderRequest, ProviderStream,
    RetryPolicy, TimeoutPhase,
    http::{
        bearer_header, client_builder, rate_limit_info, read_error_body, redact_exact,
        sensitive_header, transport, validate_base_url,
    },
    parse_retry_after, redact_secrets, retry,
};
use bh_types::{Effort, ProviderKind};
use futures_util::{StreamExt, future::BoxFuture};
use reqwest::{
    Response, Url,
    header::{
        ACCEPT, AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, HOST, HeaderMap, HeaderName,
        HeaderValue, LOCATION, PROXY_AUTHORIZATION, RETRY_AFTER, TRANSFER_ENCODING, USER_AGENT,
    },
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

pub use cache_plan::{plan_cache, plan_cache_with};
pub use capabilities::capabilities_for;

use crate::{
    assembler::ReasoningOrigin,
    capabilities::{compatible_capabilities, official_capabilities},
    stream::{Deadlines, deadline_after, provider_events},
};

pub const ANTHROPIC_API_URL: &str = "https://api.anthropic.com";
pub const ANTHROPIC_VERSION: &str = "2026-10-21";
const MESSAGES_PATH: &str = "/v1/messages";
const API_KEY_HEADER: &str = "x-api-key";
const VERSION_HEADER: &str = "anthropic-version";
const BETA_HEADER: &str = "anthropic-beta";
const APP_HEADER: &str = "x-app";
const PROVIDER_MANAGED_HEADERS: [&str; 4] =
    [API_KEY_HEADER, VERSION_HEADER, BETA_HEADER, APP_HEADER];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    pub connect: Duration,
    pub first_event: Duration,
    pub first_event_high_effort: Duration,
    pub idle: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            first_event: Duration::from_secs(60),
            first_event_high_effort: Duration::from_secs(180),
            idle: Duration::from_secs(90),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnthropicAuth {
    #[default]
    XApiKey,
    Bearer,
}

#[derive(Clone, PartialEq, Eq)]
pub struct AnthropicConfig {
    pub base_url: String,
    pub retry: RetryPolicy,
    pub timeouts: Timeouts,
    pub kind: ProviderKind,
    pub origin: Option<String>,
    pub auth: AnthropicAuth,
    pub extra_headers: Vec<(String, String)>,
    pub send_version: bool,
    pub cache_hints: bool,
    pub capabilities_override: Option<ProviderCapabilities>,
}

impl std::fmt::Debug for AnthropicConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let extra_header_names: Vec<&str> = self
            .extra_headers
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        formatter
            .debug_struct("AnthropicConfig")
            .field("base_url", &self.base_url)
            .field("retry", &self.retry)
            .field("timeouts", &self.timeouts)
            .field("kind", &self.kind)
            .field("origin", &self.origin)
            .field("auth", &self.auth)
            .field("extra_header_names", &extra_header_names)
            .field("send_version", &self.send_version)
            .field("cache_hints", &self.cache_hints)
            .field("capabilities_override", &self.capabilities_override)
            .finish()
    }
}

impl Default for AnthropicConfig {
    fn default() -> Self {
        Self {
            base_url: ANTHROPIC_API_URL.to_owned(),
            retry: RetryPolicy::default(),
            timeouts: Timeouts::default(),
            kind: ProviderKind::Anthropic,
            origin: None,
            auth: AnthropicAuth::default(),
            extra_headers: Vec::new(),
            send_version: true,
            cache_hints: false,
            capabilities_override: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dialect {
    Official,
    Compatible,
}

impl Dialect {
    fn of(kind: ProviderKind) -> Self {
        if kind == ProviderKind::Compatible {
            Self::Compatible
        } else {
            Self::Official
        }
    }
}

pub struct AnthropicProvider {
    http: reqwest::Client,
    endpoint: Url,
    header_name: &'static str,
    header: HeaderValue,
    secret: String,
    dialect: Dialect,
    extra_headers: HeaderMap,
    send_version: bool,
    cache_hints: bool,
    capabilities_override: Option<ProviderCapabilities>,
    retry: RetryPolicy,
    timeouts: Timeouts,
    reasoning_origin: ReasoningOrigin,
}

impl std::fmt::Debug for AnthropicProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AnthropicProvider")
            .field("endpoint", &self.endpoint)
            .field("header_name", &self.header_name)
            .field("secret", &"<redacted>")
            .field("dialect", &self.dialect)
            .field(
                "extra_header_names",
                &self.extra_headers.keys().collect::<Vec<_>>(),
            )
            .field("send_version", &self.send_version)
            .field("cache_hints", &self.cache_hints)
            .field("capabilities_override", &self.capabilities_override)
            .field("retry", &self.retry)
            .field("timeouts", &self.timeouts)
            .field("reasoning_origin", &self.reasoning_origin)
            .finish_non_exhaustive()
    }
}

impl AnthropicProvider {
    pub fn new(api_key: &ApiKey, config: &AnthropicConfig) -> Result<Self, ProviderError> {
        let secret = api_key.expose().to_owned();
        let (header_name, header) = match config.auth {
            AnthropicAuth::XApiKey => (API_KEY_HEADER, sensitive_header(&secret)?),
            AnthropicAuth::Bearer => (AUTHORIZATION.as_str(), bearer_header(&secret)?),
        };
        Self::build(config, header_name, header, secret)
    }

    fn build(
        config: &AnthropicConfig,
        header_name: &'static str,
        header: HeaderValue,
        secret: String,
    ) -> Result<Self, ProviderError> {
        let endpoint = messages_endpoint(&config.base_url)?;
        let reasoning_origin = reasoning_origin_for(&endpoint, config)?;
        let extra_headers = extra_header_map(&config.extra_headers)?;
        let http = client_builder(&endpoint, config.timeouts.connect)
            .build()
            .map_err(transport)?;
        Ok(Self {
            http,
            endpoint,
            header_name,
            header,
            secret,
            dialect: Dialect::of(reasoning_origin.kind),
            extra_headers,
            send_version: config.send_version,
            cache_hints: config.cache_hints,
            capabilities_override: config.capabilities_override.clone(),
            retry: config.retry,
            timeouts: config.timeouts,
            reasoning_origin,
        })
    }

    async fn attempt(
        &self,
        body: Vec<u8>,
        first_event: Duration,
    ) -> Result<(Response, Instant), ProviderError> {
        let deadline = deadline_after(first_event);
        let response = tokio::time::timeout_at(deadline, self.send(body, true))
            .await
            .map_err(|_| ProviderError::Timeout {
                phase: TimeoutPhase::FirstEvent,
            })??;
        Ok((response, deadline))
    }

    fn resolve_capabilities(&self, model: &str) -> ProviderCapabilities {
        match self.dialect {
            Dialect::Official => official_capabilities(model, self.capabilities_override.as_ref()),
            Dialect::Compatible => {
                compatible_capabilities(self.capabilities_override.as_ref(), self.cache_hints)
            }
        }
    }

    fn redact_key(&self, text: &str) -> String {
        redact_exact(text, &self.secret)
    }

    async fn send(&self, body: Vec<u8>, stream: bool) -> Result<Response, ProviderError> {
        let mut request = self
            .http
            .post(self.endpoint.clone())
            .headers(self.extra_headers.clone())
            .header(self.header_name, self.header.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(
                ACCEPT,
                if stream {
                    "text/event-stream"
                } else {
                    "application/json"
                },
            )
            .body(body);
        if self.send_version {
            request = request.header(VERSION_HEADER, ANTHROPIC_VERSION);
        }
        let response = request.send().await.map_err(transport)?;
        let request_id = response
            .headers()
            .get("request-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let status = response.status();
        if status.is_success() {
            tracing::debug!(
                request_id = request_id.as_deref(),
                "anthropic stream opened"
            );
            return Ok(response);
        }
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_retry_after);
        let location = response
            .headers()
            .get(LOCATION)
            .filter(|_| status.is_redirection())
            .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
        let unified_status = response
            .headers()
            .get("anthropic-ratelimit-unified-status")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let unified_reset = response
            .headers()
            .get("anthropic-ratelimit-unified-reset")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok());
        let rate_limit = rate_limit_info(response.headers());
        let body = read_error_body(response).await;
        let body = String::from_utf8_lossy(&body);
        let text = match location {
            Some(location) if body.is_empty() => format!("redirect to {location}"),
            Some(location) => format!("redirect to {location}: {body}"),
            None => body.into_owned(),
        };
        if status.as_u16() == 429 && unified_reset.is_some() {
            tracing::warn!(
                status = 429,
                unified_status = unified_status.as_deref(),
                unified_reset,
                "the subscription usage limit is reached"
            );
            return Err(ProviderError::UsageLimit {
                message: self.redact_key(&text),
                reset_at: unified_reset,
            });
        }
        tracing::warn!(
            status = status.as_u16(),
            request_id = request_id.as_deref(),
            "anthropic request failed"
        );
        Err(ProviderError::http(
            status.as_u16(),
            self.redact_key(&text).as_bytes(),
            request_id,
            retry_after,
        )
        .with_rate_limit(rate_limit))
    }
}

impl Provider for AnthropicProvider {
    fn supports_isolated_review(&self) -> bool {
        true
    }

    fn warm_prefix(
        &self,
        request: &ProviderRequest,
    ) -> Option<BoxFuture<'_, Result<bh_types::Usage, ProviderError>>> {
        if self.kind() != ProviderKind::Anthropic
            || !request.cache.enabled
            || !request.cache.warm_prefix
            || !request
                .cache
                .breakpoints
                .iter()
                .any(|point| point.ttl == bh_provider::CacheTtl::FiveMinutes)
        {
            return None;
        }
        let bytes = body::encode(
            request,
            &self.resolve_capabilities(&request.model),
            &self.reasoning_origin,
            self.dialect,
            false,
        )
        .ok()?;
        Some(Box::pin(async move {
            #[derive(serde::Deserialize)]
            struct Reply {
                usage: assembler::WireUsage,
            }
            let mut response = self.send(bytes, false).await?;
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(transport)? {
                if bytes.len() + chunk.len() > 65536 {
                    return Err(ProviderError::Protocol {
                        message: "cache response too large".to_owned(),
                    });
                }
                bytes.extend_from_slice(&chunk);
            }
            serde_json::from_slice::<Reply>(&bytes)
                .map(|reply| reply.usage.normalize())
                .map_err(|_| ProviderError::Protocol {
                    message: "missing cache usage".to_owned(),
                })
        }))
    }

    fn kind(&self) -> ProviderKind {
        self.reasoning_origin.kind
    }

    fn capabilities(&self, model: &str) -> ProviderCapabilities {
        self.resolve_capabilities(model)
    }

    fn stream(
        &self,
        request: ProviderRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
        Box::pin(async move {
            let body = body::encode(
                &request,
                &self.resolve_capabilities(&request.model),
                &self.reasoning_origin,
                self.dialect,
                true,
            )?;
            let first_event = if request.reasoning.effort >= Effort::High {
                self.timeouts.first_event_high_effort
            } else {
                self.timeouts.first_event
            };
            let (response, first_event_deadline) = retry(&self.retry, &cancel, || {
                self.attempt(body.clone(), first_event)
            })
            .await?;
            let chunks = response
                .bytes_stream()
                .map(|chunk| chunk.map_err(transport));
            let secret = self.secret.clone();
            Ok(provider_events(
                chunks,
                cancel,
                Deadlines {
                    first_event: first_event_deadline,
                    idle: self.timeouts.idle,
                },
                self.reasoning_origin.clone(),
            )
            .map(move |item| item.map_err(|error| redact_stream_error(error, &secret)))
            .boxed())
        })
    }
}

fn redact_stream_error(error: ProviderError, secret: &str) -> ProviderError {
    let redact = |text: &str| redact_secrets(&redact_exact(text, secret));
    match error {
        ProviderError::Stream { kind, message } => ProviderError::Stream {
            kind: redact(&kind),
            message: redact(&message),
        },
        ProviderError::Protocol { message } => ProviderError::Protocol {
            message: redact(&message),
        },
        other => other,
    }
}

fn reasoning_origin_for(
    endpoint: &Url,
    config: &AnthropicConfig,
) -> Result<ReasoningOrigin, ProviderError> {
    let serialized = endpoint.origin().ascii_serialization();
    let origin = (serialized != ANTHROPIC_API_URL).then_some(serialized);
    let kind = if origin.is_some() {
        ProviderKind::Compatible
    } else {
        ProviderKind::Anthropic
    };
    let shown_origin = origin.as_deref().unwrap_or(ANTHROPIC_API_URL);
    if config.kind != kind {
        return Err(ProviderError::InvalidRequest {
            reason: format!(
                "provider kind {:?} does not match base URL origin {shown_origin}, which requires {kind:?}",
                config.kind
            ),
        });
    }
    if config.origin.is_some() && config.origin != origin {
        return Err(ProviderError::InvalidRequest {
            reason: format!("configured origin does not match base URL origin {shown_origin}"),
        });
    }
    Ok(ReasoningOrigin { kind, origin })
}

fn extra_header_map(pairs: &[(String, String)]) -> Result<HeaderMap, ProviderError> {
    let invalid = |reason: String| ProviderError::InvalidRequest { reason };
    let reserved = [
        AUTHORIZATION,
        PROXY_AUTHORIZATION,
        CONTENT_TYPE,
        CONTENT_LENGTH,
        TRANSFER_ENCODING,
        ACCEPT,
        HOST,
        USER_AGENT,
    ];
    let mut headers = HeaderMap::with_capacity(pairs.len());
    for (name, value) in pairs {
        let header_name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| invalid(format!("extra header {name:?} has an invalid name")))?;
        if reserved.contains(&header_name)
            || PROVIDER_MANAGED_HEADERS.contains(&header_name.as_str())
        {
            return Err(invalid(format!(
                "extra header {name:?} is managed by the provider"
            )));
        }
        let header_value = HeaderValue::from_str(value)
            .map_err(|_| invalid(format!("extra header {name:?} has an invalid value")))?;
        if headers.insert(header_name, header_value).is_some() {
            return Err(invalid(format!("extra header {name:?} is repeated")));
        }
    }
    Ok(headers)
}

fn messages_endpoint(base_url: &str) -> Result<Url, ProviderError> {
    let base = validate_base_url(base_url)?;
    let joined = format!("{}{MESSAGES_PATH}", base.as_str().trim_end_matches('/'));
    Url::parse(&joined).map_err(|error| ProviderError::InvalidRequest {
        reason: format!("base URL cannot be joined: {error}"),
    })
}
