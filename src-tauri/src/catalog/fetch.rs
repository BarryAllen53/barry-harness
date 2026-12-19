use std::{
    hash::{BuildHasher, RandomState},
    time::Duration,
};

use bh_provider::{RetryPolicy, http, parse_retry_after};
use reqwest::{RequestBuilder, StatusCode, Url, header::RETRY_AFTER};
use serde_json::Value;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const BODY_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListError {
    Rejected { status: u16 },
    Unavailable { status: Option<u16> },
    Refused { status: u16 },
    Unreadable,
    Credential,
    BadAddress,
}

pub fn client(base: &str) -> Result<reqwest::Client, ListError> {
    let url = Url::parse(base).map_err(|_| ListError::BadAddress)?;
    http::client_builder(&url, CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|error| {
            tracing::warn!(error = %error.without_url(), "the model list client could not start");
            ListError::Unavailable { status: None }
        })
}

pub fn endpoint(base: &str, path: &str, query: &[(&str, &str)]) -> Result<Url, ListError> {
    let mut url = Url::parse(base)
        .and_then(|base| base.join(path))
        .map_err(|_| ListError::BadAddress)?;
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    Ok(url)
}

pub fn bearer(request: RequestBuilder, token: &str) -> Result<RequestBuilder, ListError> {
    let header = http::bearer_header(token).map_err(|_| ListError::Credential)?;
    Ok(request.header("authorization", header))
}

pub fn with_sensitive_header(
    request: RequestBuilder,
    name: &'static str,
    value: &str,
) -> Result<RequestBuilder, ListError> {
    let header = http::sensitive_header(value).map_err(|_| ListError::Credential)?;
    Ok(request.header(name, header))
}

enum Attempt {
    Done(Result<Value, ListError>),
    Again {
        status: Option<u16>,
        retry_after: Option<Duration>,
    },
}

pub async fn json(
    provider: &str,
    policy: &RetryPolicy,
    body_limit: usize,
    build: impl Fn() -> Result<RequestBuilder, ListError>,
) -> Result<Value, ListError> {
    let attempts = policy.max_attempts.max(1);
    let mut retry_index = 0;
    loop {
        let (status, retry_after) = match attempt(provider, build()?, body_limit).await {
            Attempt::Done(outcome) => return outcome,
            Attempt::Again {
                status,
                retry_after,
            } => (status, retry_after),
        };
        if retry_index + 1 >= attempts {
            return Err(ListError::Unavailable { status });
        }
        let delay = policy.delay(
            retry_index,
            retry_after,
            RandomState::new().hash_one(retry_index),
        );
        tracing::info!(
            provider,
            status,
            attempt = retry_index + 1,
            delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            "retrying the model list request"
        );
        tokio::time::sleep(delay).await;
        retry_index += 1;
    }
}

async fn attempt(provider: &str, request: RequestBuilder, body_limit: usize) -> Attempt {
    let Ok(response) = request.send().await else {
        tracing::warn!(provider, "the model list request failed");
        return Attempt::Again {
            status: None,
            retry_after: None,
        };
    };
    let status = response.status();
    if status.is_success() {
        let body = http::read_limited(response, body_limit, BODY_TIMEOUT).await;
        return Attempt::Done(serde_json::from_slice(&body).map_err(|_| {
            tracing::warn!(provider, "the model list answer could not be read");
            ListError::Unreadable
        }));
    }
    tracing::warn!(
        provider,
        status = status.as_u16(),
        "the model list request was refused"
    );
    if status == StatusCode::UNAUTHORIZED {
        return Attempt::Done(Err(ListError::Rejected {
            status: status.as_u16(),
        }));
    }
    if status.is_server_error()
        || matches!(
            status,
            StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT
        )
    {
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_retry_after);
        return Attempt::Again {
            status: Some(status.as_u16()),
            retry_after,
        };
    }
    Attempt::Done(Err(ListError::Refused {
        status: status.as_u16(),
    }))
}

pub fn number(item: &Value, key: &str) -> Option<u32> {
    item.get(key)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_credentials_are_redacted_in_request_diagnostics() {
        let client = reqwest::Client::new();
        let request = || client.get("https://example.com/models");
        let marker = "catalog-redaction-marker";
        for (name, builder) in [
            ("authorization", bearer(request(), marker)),
            (
                "x-api-key",
                with_sensitive_header(request(), "x-api-key", marker),
            ),
            (
                "x-goog-api-key",
                with_sensitive_header(request(), "x-goog-api-key", marker),
            ),
        ] {
            let builder = builder.expect("valid credentials");
            assert!(!format!("{builder:?}").contains(marker));
            let request = builder.build().expect("valid request");
            assert!(request.headers()[name].is_sensitive());
            assert!(!format!("{request:?}").contains(marker));
        }
    }
}
