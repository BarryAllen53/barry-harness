use std::{error::Error as _, net::IpAddr, time::Duration};

use reqwest::{
    ClientBuilder, Response, Url,
    header::{HeaderMap, HeaderValue, RETRY_AFTER},
    redirect,
};

use crate::{ProviderError, RateLimitInfo, parse_retry_after};

const USER_AGENT: &str = concat!("BarryHarness/", env!("CARGO_PKG_VERSION"));
pub const ERROR_BODY_LIMIT: usize = 4_096;
const ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(10);
const REDACTED_SECRET: &str = "[REDACTED]";

pub fn validate_base_url(base_url: &str) -> Result<Url, ProviderError> {
    let invalid = |reason: &str| ProviderError::InvalidRequest {
        reason: format!("base URL {reason}"),
    };
    let url = Url::parse(base_url).map_err(|error| invalid(&format!("is not valid: {error}")))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("must not contain credentials"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("must not contain a query or fragment"));
    }
    match url.scheme() {
        "https" => {}
        "http" if is_loopback(&url) => {}
        "http" => return Err(invalid("must use https unless the host is loopback")),
        other => return Err(invalid(&format!("has unsupported scheme {other}"))),
    }
    Ok(url)
}

fn is_loopback(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    })
}

pub fn client_builder(endpoint: &Url, connect_timeout: Duration) -> ClientBuilder {
    if is_loopback(endpoint) {
        loopback_client_builder(connect_timeout)
    } else {
        hardened_client_builder(connect_timeout)
    }
}

pub fn loopback_client_builder(connect_timeout: Duration) -> ClientBuilder {
    hardened_client_builder(connect_timeout).no_proxy()
}

fn hardened_client_builder(connect_timeout: Duration) -> ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(connect_timeout)
        .redirect(redirect::Policy::none())
        .user_agent(USER_AGENT)
}

pub fn transport(error: reqwest::Error) -> ProviderError {
    let error = error.without_url();
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    ProviderError::Transport { message }
}

pub async fn read_error_body(response: Response) -> Vec<u8> {
    read_limited(response, ERROR_BODY_LIMIT, ERROR_BODY_TIMEOUT).await
}

pub async fn read_limited(mut response: Response, limit: usize, timeout: Duration) -> Vec<u8> {
    let mut body = Vec::new();
    let collect = async {
        while body.len() < limit {
            match response.chunk().await {
                Ok(Some(chunk)) => body.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(error = %transport(error), "a response body was cut short");
                    break;
                }
            }
        }
    };
    if tokio::time::timeout(timeout, collect).await.is_err() {
        tracing::warn!("a response body took too long and was cut short");
    }
    if body.len() >= limit {
        tracing::warn!(limit, "a response body was cut at the size limit");
    }
    body.truncate(limit);
    body
}

pub fn sensitive_header(value: &str) -> Result<HeaderValue, ProviderError> {
    let mut header = HeaderValue::from_str(value).map_err(|_| ProviderError::Auth {
        message: "the credential contains characters that are not valid in a header".to_owned(),
    })?;
    header.set_sensitive(true);
    Ok(header)
}

pub fn bearer_header(token: &str) -> Result<HeaderValue, ProviderError> {
    sensitive_header(&format!("Bearer {token}"))
}

pub fn redact_exact(text: &str, secret: &str) -> String {
    let mut forms = vec![
        percent_encoded(secret, b"0123456789ABCDEF"),
        percent_encoded(secret, b"0123456789abcdef"),
        secret.to_owned(),
    ];
    forms.dedup();
    forms
        .iter()
        .filter(|form| !form.is_empty())
        .fold(text.to_owned(), |redacted, form| {
            redacted.replace(form.as_str(), REDACTED_SECRET)
        })
}

fn percent_encoded(text: &str, hex_digits: &[u8; 16]) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(hex_digits[usize::from(byte >> 4)]));
            encoded.push(char::from(hex_digits[usize::from(byte & 0x0F)]));
        }
    }
    encoded
}

pub fn rate_limit_info(headers: &HeaderMap) -> Option<RateLimitInfo> {
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let remaining = |name: &str| text(name).and_then(|value| value.trim().parse::<u64>().ok());
    let reset = |name: &str| text(name).and_then(parse_reset);
    let info = RateLimitInfo {
        retry_after: text(RETRY_AFTER.as_str()).and_then(parse_retry_after),
        remaining_requests: remaining("x-ratelimit-remaining-requests"),
        remaining_tokens: remaining("x-ratelimit-remaining-tokens"),
        reset_requests: reset("x-ratelimit-reset-requests"),
        reset_tokens: reset("x-ratelimit-reset-tokens"),
    };
    (info != RateLimitInfo::default()).then_some(info)
}

fn parse_reset(value: &str) -> Option<Duration> {
    let value = value.trim();
    if let Some(seconds) = parse_retry_after(value) {
        return Some(seconds);
    }
    if value.is_empty() {
        return None;
    }
    let mut total = Duration::ZERO;
    let mut rest = value;
    while !rest.is_empty() {
        let number_len = rest.find(|character: char| !is_number_character(character))?;
        if number_len == 0 {
            return None;
        }
        let (number, tail) = rest.split_at(number_len);
        let unit_len = tail.find(is_number_character).unwrap_or(tail.len());
        let (unit, next) = tail.split_at(unit_len);
        let unit_seconds = match unit {
            "h" => 3_600.0,
            "m" => 60.0,
            "s" => 1.0,
            "ms" => 0.001,
            _ => return None,
        };
        let amount: f64 = number.parse().ok()?;
        total = total.saturating_add(Duration::try_from_secs_f64(amount * unit_seconds).ok()?);
        rest = next;
    }
    Some(total)
}

fn is_number_character(character: char) -> bool {
    character.is_ascii_digit() || character == '.'
}
