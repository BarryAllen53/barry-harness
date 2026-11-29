use std::net::{Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};

const MAX_SLUG_LEN: usize = 40;
const MAX_URL_LEN: usize = 2048;
const HTTPS_PREFIX: &str = "https://";
const MAX_HEADER_NAME_LEN: usize = 128;
const MAX_HEADER_VALUE_LEN: usize = 1024;
const SECRET_HEADER_MARKERS: &[&str] = &[
    "auth",
    "key",
    "token",
    "secret",
    "cookie",
    "session",
    "pass",
    "pwd",
    "credential",
    "sig",
    "jwt",
    "bearer",
];
const RESERVED_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "te",
    "trailer",
    "upgrade",
    "proxy-authorization",
];
const RESERVED_HEADER_PREFIX: &str = "x-forwarded-";
const ADAPTER_HEADERS: &[&str] = &["content-type", "accept"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSpec {
    pub id: String,
    pub name: String,
    pub group: ProviderGroup,
    pub base_url: String,
    pub protocol: Protocol,
    pub auth: AuthStyle,
    #[serde(default)]
    pub extra_headers: Vec<(String, String)>,
    pub models: ModelSource,
    #[serde(default, alias = "fallback_models")]
    pub static_models: Vec<String>,
    #[serde(default)]
    pub models_dev_key: Option<String>,
    #[serde(default)]
    pub reasoning: ReasoningStyle,
    #[serde(default)]
    pub reasoning_delta_fields: Vec<String>,
    pub credential_key: String,
    #[serde(default)]
    pub env_var: Option<String>,
    #[serde(default)]
    pub send_version: bool,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_output: Option<u32>,
    #[serde(default)]
    pub routes: Vec<ProviderRoute>,
    #[serde(default)]
    pub models_url: Option<String>,
    #[serde(default)]
    pub filter_models_by_protocol: bool,
    #[serde(default)]
    pub session_header: Option<String>,
    #[serde(default)]
    pub notes_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderGroup {
    Gateway,
    Lab,
    Local,
    Custom,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRoute {
    pub api: String,
    pub base_url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[serde(rename = "openai_chat")]
    OpenAiChat,
    #[serde(rename = "openai_responses")]
    OpenAiResponses,
    AnthropicMessages,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuthStyle {
    Bearer,
    Header { name: String },
    XApiKey,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelSource {
    Live {
        path: String,
        list_key: String,
        id_key: String,
        #[serde(default)]
        label_key: Option<String>,
    },
    Static,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "field", rename_all = "snake_case")]
pub enum ReasoningStyle {
    #[default]
    None,
    EffortField(String),
    NestedEffort(String),
    ThinkingToggle(String),
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SpecError {
    #[error(
        "{field} must start with a lowercase letter or digit and hold at most 40 lowercase letters, digits or hyphens"
    )]
    InvalidSlug { field: &'static str },
    #[error("base URL {reason}")]
    InvalidBaseUrl { reason: &'static str },
    #[error("header name {name:?} is not a valid HTTP token")]
    InvalidHeaderName { name: String },
    #[error("header {name:?} has a value that is not printable ASCII or is too long")]
    InvalidHeaderValue { name: String },
    #[error("extra header {name:?} looks like a credential and must not be stored in the spec")]
    SecretHeader { name: String },
    #[error(
        "header {name:?} is managed by the HTTP client or the adapter and must not be set in the spec"
    )]
    ReservedHeader { name: String },
    #[error(
        "a custom auth header must not be named Authorization; use the bearer style for Authorization"
    )]
    AuthorizationHeader,
    #[error("only local providers may skip authentication")]
    UnauthenticatedRemote,
    #[error(
        "model list path must start with a single / and contain no query, fragment, backslash, dot segment or unsafe percent escape"
    )]
    InvalidModelsPath,
    #[error("notes URL must be printable ASCII starting with https:// and at most 2048 bytes")]
    InvalidNotesUrl,
    #[error(
        "environment variable name must hold only uppercase letters, digits and underscores and not start with a digit"
    )]
    InvalidEnvVar,
}

impl ProviderSpec {
    pub fn validate(&self) -> Result<(), SpecError> {
        validate_slug(&self.id, "provider id")?;
        validate_slug(&self.credential_key, "credential key")?;
        validate_base_url(&self.base_url)?;
        if let AuthStyle::Header { name } = &self.auth {
            validate_header_name(name)?;
            if name.eq_ignore_ascii_case("authorization") {
                return Err(SpecError::AuthorizationHeader);
            }
            if is_reserved_header(name) || is_adapter_header(name) {
                return Err(SpecError::ReservedHeader { name: name.clone() });
            }
        }
        if self.auth == AuthStyle::None && self.group != ProviderGroup::Local {
            return Err(SpecError::UnauthenticatedRemote);
        }
        for (name, value) in &self.extra_headers {
            validate_header_name(name)?;
            if is_reserved_header(name) {
                return Err(SpecError::ReservedHeader { name: name.clone() });
            }
            if is_secret_header(name, &self.auth) {
                return Err(SpecError::SecretHeader { name: name.clone() });
            }
            if !is_header_value(value) {
                return Err(SpecError::InvalidHeaderValue { name: name.clone() });
            }
        }
        if let ModelSource::Live { path, .. } = &self.models {
            validate_models_path(path)?;
        }
        if let Some(name) = &self.session_header {
            validate_header_name(name)?;
            if name.eq_ignore_ascii_case("authorization")
                || is_reserved_header(name)
                || is_adapter_header(name)
            {
                return Err(SpecError::ReservedHeader { name: name.clone() });
            }
        }
        if let Some(env_var) = &self.env_var {
            validate_env_var(env_var)?;
        }
        if let Some(notes_url) = &self.notes_url {
            validate_notes_url(notes_url)?;
        }
        if let Some(models_url) = &self.models_url {
            validate_https_url(models_url)?;
        }
        if self.routes.len() > 4 {
            return Err(SpecError::InvalidBaseUrl {
                reason: "holds more than four routes",
            });
        }
        for route in &self.routes {
            validate_base_url(&route.base_url)?;
            if !is_api_name(&route.api) {
                return Err(SpecError::InvalidBaseUrl {
                    reason: "holds a route with an api name that is empty or not a known family",
                });
            }
        }
        Ok(())
    }
}

fn validate_slug(slug: &str, field: &'static str) -> Result<(), SpecError> {
    let bytes = slug.as_bytes();
    let well_formed = bytes.len() <= MAX_SLUG_LEN
        && bytes
            .first()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-');
    if well_formed {
        Ok(())
    } else {
        Err(SpecError::InvalidSlug { field })
    }
}

fn validate_base_url(url: &str) -> Result<(), SpecError> {
    let invalid = |reason| Err(SpecError::InvalidBaseUrl { reason });
    if url.len() > MAX_URL_LEN {
        return invalid("is too long");
    }
    if !url.bytes().all(|byte| byte.is_ascii_graphic()) {
        return invalid("must be printable ASCII without whitespace");
    }
    if url.contains(['?', '#']) {
        return invalid("must not contain a query or fragment");
    }
    if url.contains('\\') {
        return invalid("must not contain a backslash");
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return invalid("must start with https:// or http://");
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    if authority.contains('@') {
        return invalid("must not contain credentials");
    }
    if !is_safe_path(path) {
        return invalid("must not contain dot segments or unsafe percent escapes");
    }
    let Some((host, port)) = split_host_port(authority) else {
        return invalid("has a malformed host or port");
    };
    if port.is_some_and(|port| !is_port(port)) {
        return invalid("has an invalid port");
    }
    let Some(loopback) = host_is_loopback(host) else {
        return invalid("has an invalid host");
    };
    if scheme.eq_ignore_ascii_case("https") || (scheme.eq_ignore_ascii_case("http") && loopback) {
        Ok(())
    } else if scheme.eq_ignore_ascii_case("http") {
        invalid("must use https unless the host is loopback")
    } else {
        invalid("must use the https or http scheme")
    }
}

fn split_host_port(authority: &str) -> Option<(&str, Option<&str>)> {
    if let Some(bracketed) = authority.strip_prefix('[') {
        let (address, after) = bracketed.split_once(']')?;
        let port = match after {
            "" => None,
            _ => Some(after.strip_prefix(':')?),
        };
        return address
            .parse::<Ipv6Addr>()
            .is_ok()
            .then_some((address, port));
    }
    match authority.split_once(':') {
        Some((host, port)) => Some((host, Some(port))),
        None => Some((authority, None)),
    }
}

fn is_port(port: &str) -> bool {
    !port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|number| number != 0)
}

fn host_is_loopback(host: &str) -> Option<bool> {
    if let Ok(address) = host.parse::<Ipv6Addr>() {
        return Some(address.is_loopback());
    }
    if let Ok(address) = host.parse::<Ipv4Addr>() {
        return Some(address.is_loopback());
    }
    let labels_valid = !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        });
    labels_valid.then_some(host.eq_ignore_ascii_case("localhost"))
}

fn validate_header_name(name: &str) -> Result<(), SpecError> {
    let is_token_byte =
        |byte: u8| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte);
    if !name.is_empty() && name.len() <= MAX_HEADER_NAME_LEN && name.bytes().all(is_token_byte) {
        Ok(())
    } else {
        Err(SpecError::InvalidHeaderName {
            name: name.to_owned(),
        })
    }
}

fn is_reserved_header(name: &str) -> bool {
    let lowered = name.to_ascii_lowercase();
    RESERVED_HEADERS.contains(&lowered.as_str()) || lowered.starts_with(RESERVED_HEADER_PREFIX)
}

fn is_adapter_header(name: &str) -> bool {
    ADAPTER_HEADERS
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(name))
}

fn is_secret_header(name: &str, auth: &AuthStyle) -> bool {
    let lowered = name.to_ascii_lowercase();
    let collides_with_auth = matches!(auth, AuthStyle::Header { name: auth_name } if auth_name.eq_ignore_ascii_case(name));
    collides_with_auth
        || SECRET_HEADER_MARKERS
            .iter()
            .any(|marker| lowered.contains(marker))
}

fn is_header_value(value: &str) -> bool {
    value.len() <= MAX_HEADER_VALUE_LEN
        && value
            .bytes()
            .all(|byte| byte == b'\t' || (b' '..=b'~').contains(&byte))
}

fn validate_models_path(path: &str) -> Result<(), SpecError> {
    if path.starts_with('/') && !path.starts_with("//") && is_safe_path(path) {
        Ok(())
    } else {
        Err(SpecError::InvalidModelsPath)
    }
}

fn is_safe_path(path: &str) -> bool {
    path.bytes().all(|byte| byte.is_ascii_graphic())
        && !path.contains(['?', '#', '\\'])
        && path.split('/').all(|segment| {
            decode_segment(segment).is_some_and(|decoded| decoded != b"." && decoded != b"..")
        })
}

fn decode_segment(segment: &str) -> Option<Vec<u8>> {
    let bytes = segment.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let high = hex_value(*bytes.get(index + 1)?)?;
            let low = hex_value(*bytes.get(index + 2)?)?;
            let value = (high << 4) | low;
            if !(b' '..=b'~').contains(&value) || b"/\\%".contains(&value) {
                return None;
            }
            decoded.push(value);
            index += 3;
        } else {
            decoded.push(byte);
            index += 1;
        }
    }
    Some(decoded)
}

fn hex_value(digit: u8) -> Option<u8> {
    char::from(digit)
        .to_digit(16)
        .and_then(|value| u8::try_from(value).ok())
}

fn is_api_name(api: &str) -> bool {
    matches!(api, "chat-completions" | "responses" | "messages")
}

fn validate_https_url(url: &str) -> Result<(), SpecError> {
    let well_formed = url.len() <= MAX_URL_LEN
        && url.bytes().all(|byte| byte.is_ascii_graphic())
        && url
            .get(..HTTPS_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(HTTPS_PREFIX))
        && url.len() > HTTPS_PREFIX.len();
    if well_formed {
        Ok(())
    } else {
        Err(SpecError::InvalidNotesUrl)
    }
}

fn validate_notes_url(url: &str) -> Result<(), SpecError> {
    let well_formed = url.len() <= MAX_URL_LEN
        && url.bytes().all(|byte| byte.is_ascii_graphic())
        && url
            .get(..HTTPS_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(HTTPS_PREFIX))
        && url.len() > HTTPS_PREFIX.len();
    if well_formed {
        Ok(())
    } else {
        Err(SpecError::InvalidNotesUrl)
    }
}

fn validate_env_var(name: &str) -> Result<(), SpecError> {
    let well_formed = name
        .bytes()
        .next()
        .is_some_and(|first| first.is_ascii_uppercase() || first == b'_')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_');
    if well_formed {
        Ok(())
    } else {
        Err(SpecError::InvalidEnvVar)
    }
}
