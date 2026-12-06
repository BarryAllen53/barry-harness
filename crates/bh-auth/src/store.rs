use std::net::IpAddr;

use rand::RngExt;
use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::{AuthError, AuthErrorKind, ProviderId, Tokens};

pub const SERVICE: &str = "com.barryharness.desktop";
const MAX_SECRET_UTF16_UNITS: usize = 1_280;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    OAuth,
    ApiKey,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OAuth => "oauth",
            Self::ApiKey => "api_key",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum Credential {
    OAuth(Tokens),
    ApiKey(String),
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OAuth(tokens) => formatter.debug_tuple("OAuth").field(tokens).finish(),
            Self::ApiKey(_) => formatter
                .debug_tuple("ApiKey")
                .field(&"<redacted>")
                .finish(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct CompatCredential {
    pub key: String,
    pub origin: Option<String>,
}

impl std::fmt::Debug for CompatCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CompatCredential")
            .field("key", &"<redacted>")
            .field("origin", &self.origin)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInState {
    pub account_label: Option<String>,
    pub expires_at: u64,
}

struct KeyringBackend {
    service: String,
}

impl Default for KeyringBackend {
    fn default() -> Self {
        Self {
            service: SERVICE.to_owned(),
        }
    }
}

trait Backend: Send + Sync {
    fn read(&self, user: &str) -> Result<Option<String>, AuthError>;
    fn write(&self, user: &str, secret: &str) -> Result<(), AuthError>;
    fn erase(&self, user: &str) -> Result<(), AuthError>;
}

impl Backend for KeyringBackend {
    fn read(&self, user: &str) -> Result<Option<String>, AuthError> {
        let entry = self.entry(user)?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(store_error(&error)),
        }
    }

    fn write(&self, user: &str, secret: &str) -> Result<(), AuthError> {
        self.entry(user)?
            .set_password(secret)
            .map_err(|error| store_error(&error))
    }

    fn erase(&self, user: &str) -> Result<(), AuthError> {
        match self.entry(user)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(store_error(&error)),
        }
    }
}

impl KeyringBackend {
    fn entry(&self, user: &str) -> Result<keyring::Entry, AuthError> {
        keyring::Entry::new(&self.service, user).map_err(|error| store_error(&error))
    }
}

fn store_error(error: &keyring::Error) -> AuthError {
    AuthError::new(
        AuthErrorKind::Store,
        format!("the credential store rejected the request: {error}"),
    )
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Wire {
    OAuth {
        access: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        access_parts: Vec<String>,
        refresh: Option<String>,
        expires_at: u64,
        account_label: Option<String>,
        account_id: Option<String>,
    },
    ApiKey {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<String>,
    },
}

const COMPAT_SLUG_MAX_BYTES: usize = 40;

fn validate_compat_slug(slug: &str) -> Result<(), AuthError> {
    let bytes = slug.as_bytes();
    let well_formed = matches!(bytes.first(), Some(first) if first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.len() <= COMPAT_SLUG_MAX_BYTES
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-');
    if well_formed {
        Ok(())
    } else {
        Err(AuthError::configuration(
            "a provider slug must start with a lowercase letter or digit and hold at most 40 lowercase letters, digits or hyphens",
        ))
    }
}

fn exceeds_store_limit(secret: &str) -> bool {
    secret.encode_utf16().count() > MAX_SECRET_UTF16_UNITS
}

fn split_access(access: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut units = 0;
    for character in access.chars() {
        if units + character.len_utf16() > 1000 {
            parts.push(std::mem::take(&mut part));
            units = 0;
        }
        part.push(character);
        units += character.len_utf16();
    }
    if !part.is_empty() {
        parts.push(part);
    }
    parts
}

fn validate_origin(origin: &str) -> Result<(), AuthError> {
    let invalid = || {
        AuthError::configuration(
            "an origin must be written in canonical form as scheme://host[:port] in lowercase, with no default or zero port, path, query or fragment, and use https unless the host is loopback",
        )
    };
    let url = Url::parse(origin).map_err(|_| invalid())?;
    let canonical = url.origin().ascii_serialization() == origin && url.port() != Some(0);
    let secure = match url.scheme() {
        "https" => url.host_str().is_some(),
        "http" => url.host_str().is_some_and(is_loopback_host),
        _ => false,
    };
    if canonical && secure {
        Ok(())
    } else {
        Err(invalid())
    }
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

fn decode(secret: &str) -> Result<Wire, AuthError> {
    serde_json::from_str(secret).map_err(|error| {
        AuthError::new(
            AuthErrorKind::Store,
            format!("the stored credential is unreadable: {error}"),
        )
    })
}

fn encode(wire: &Wire) -> Result<String, AuthError> {
    serde_json::to_string(wire).map_err(|error| {
        AuthError::new(
            AuthErrorKind::Store,
            format!("the credential could not be encoded: {error}"),
        )
    })
}

pub struct CredentialStore {
    backend: Box<dyn Backend>,
}

impl CredentialStore {
    pub fn new() -> Self {
        Self {
            backend: Box::new(KeyringBackend::default()),
        }
    }

    fn user(provider: ProviderId, mode: Mode) -> String {
        let provider = match provider {
            ProviderId::Anthropic => "anthropic",
            ProviderId::OpenAi => "openai",
            ProviderId::Gemini => "gemini",
        };
        format!("{provider}:{}", mode.as_str())
    }

    pub fn get(&self, provider: ProviderId, mode: Mode) -> Result<Option<Credential>, AuthError> {
        let Some(secret) = self.backend.read(&Self::user(provider, mode))? else {
            return Ok(None);
        };
        Ok(Some(match decode(&secret)? {
            Wire::OAuth {
                access,
                access_parts,
                refresh,
                expires_at,
                account_label,
                account_id,
            } => Credential::OAuth(Tokens {
                access: if access_parts.is_empty() {
                    access.unwrap_or_default()
                } else {
                    let mut joined = String::new();
                    for part in access_parts {
                        if !part.starts_with(&format!("{}:access:", Self::user(provider, mode))) {
                            return Err(AuthError::new(
                                AuthErrorKind::Store,
                                "the saved sign-in is invalid",
                            ));
                        }
                        let fragment = self.backend.read(&part)?.ok_or_else(|| {
                            AuthError::new(
                                AuthErrorKind::Store,
                                "part of the saved sign-in is missing",
                            )
                        })?;
                        joined.push_str(&fragment);
                    }
                    joined
                },
                refresh,
                expires_at,
                account_label,
                account_id,
            }),
            Wire::ApiKey { key, .. } => Credential::ApiKey(key),
        }))
    }

    pub fn set(
        &self,
        provider: ProviderId,
        mode: Mode,
        credential: &Credential,
    ) -> Result<(), AuthError> {
        let wire = match credential {
            Credential::OAuth(tokens) => Wire::OAuth {
                access: Some(tokens.access.clone()),
                access_parts: Vec::new(),
                refresh: tokens.refresh.clone(),
                expires_at: tokens.expires_at,
                account_label: tokens.account_label.clone(),
                account_id: tokens.account_id.clone(),
            },
            Credential::ApiKey(key) => Wire::ApiKey {
                key: key.clone(),
                origin: None,
            },
        };
        let user = Self::user(provider, mode);
        let previous = self
            .backend
            .read(&user)?
            .map(|old| decode(&old))
            .transpose()?;
        let mut wire = wire;
        let mut secret = encode(&wire)?;
        let mut written: Vec<String> = Vec::new();
        if exceeds_store_limit(&secret)
            && let Wire::OAuth {
                access,
                access_parts,
                ..
            } = &mut wire
        {
            let access_text = access.take().unwrap_or_default();
            let fragments = split_access(&access_text);
            let nonce: u64 = rand::rng().random();
            for (index, fragment) in fragments.iter().enumerate() {
                let name = format!("{user}:access:{nonce:016x}:{index}");
                if let Err(error) = self.backend.write(&name, fragment) {
                    for part in &written {
                        let _ = self.backend.erase(part);
                    }
                    return Err(error);
                }
                written.push(name);
            }
            access_parts.clone_from(&written);
            secret = encode(&wire)?;
        }
        if exceeds_store_limit(&secret) {
            for part in &written {
                let _ = self.backend.erase(part);
            }
            return Err(AuthError::new(
                AuthErrorKind::Store,
                "the sign-in is too large to save",
            ));
        }
        if let Err(error) = self.backend.write(&user, &secret) {
            for part in &written {
                let _ = self.backend.erase(part);
            }
            return Err(error);
        }
        if let Some(Wire::OAuth { access_parts, .. }) = previous {
            for part in access_parts {
                if part.starts_with(&format!("{user}:access:")) {
                    let _ = self.backend.erase(&part);
                }
            }
        }
        Ok(())
    }

    pub fn delete(&self, provider: ProviderId, mode: Mode) -> Result<(), AuthError> {
        let user = Self::user(provider, mode);
        let previous = self.backend.read(&user)?.and_then(|old| decode(&old).ok());
        self.backend.erase(&user)?;
        if let Some(Wire::OAuth { access_parts, .. }) = previous {
            for part in access_parts {
                if part.starts_with(&format!("{user}:access:")) {
                    let _ = self.backend.erase(&part);
                }
            }
        }
        Ok(())
    }

    fn compat_user(slug: &str) -> Result<String, AuthError> {
        validate_compat_slug(slug)?;
        Ok(format!("compat:{slug}:{}", Mode::ApiKey.as_str()))
    }

    pub fn get_compat(&self, slug: &str) -> Result<Option<CompatCredential>, AuthError> {
        let Some(secret) = self.backend.read(&Self::compat_user(slug)?)? else {
            return Ok(None);
        };
        match decode(&secret)? {
            Wire::ApiKey { key, origin } => Ok(Some(CompatCredential { key, origin })),
            Wire::OAuth { .. } => Err(AuthError::new(
                AuthErrorKind::Store,
                "the stored credential for this provider is not an api key",
            )),
        }
    }

    pub fn set_compat(&self, slug: &str, key: &str, origin: Option<&str>) -> Result<(), AuthError> {
        let user = Self::compat_user(slug)?;
        if let Some(origin) = origin {
            validate_origin(origin)?;
        }
        let secret = encode(&Wire::ApiKey {
            key: key.to_owned(),
            origin: origin.map(str::to_owned),
        })?;
        if exceeds_store_limit(&secret) {
            return Err(AuthError::new(
                AuthErrorKind::Store,
                format!(
                    "the api key and origin exceed the credential store limit of {MAX_SECRET_UTF16_UNITS} utf-16 code units"
                ),
            ));
        }
        self.backend.write(&user, &secret)
    }

    pub fn delete_compat(&self, slug: &str) -> Result<(), AuthError> {
        self.backend.erase(&Self::compat_user(slug)?)
    }

    pub fn state(
        &self,
        provider: ProviderId,
        mode: Mode,
    ) -> Result<Option<SignInState>, AuthError> {
        match self.get(provider, mode)? {
            Some(Credential::OAuth(tokens)) => Ok(Some(SignInState {
                account_label: tokens.account_label,
                expires_at: tokens.expires_at,
            })),
            Some(Credential::ApiKey(_)) | None => Ok(None),
        }
    }
}

impl Default for CredentialStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod persistence_tests {
    use super::{
        AuthError, AuthErrorKind, Backend, Credential, CredentialStore, Mode, ProviderId, Tokens,
    };
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };

    #[derive(Default)]
    struct Memory {
        values: Mutex<HashMap<String, String>>,
        fail_main_write: Mutex<bool>,
    }

    impl Backend for Arc<Memory> {
        fn read(&self, user: &str) -> Result<Option<String>, AuthError> {
            Ok(self.values.lock().unwrap().get(user).cloned())
        }
        fn write(&self, user: &str, secret: &str) -> Result<(), AuthError> {
            if !user.contains(":access:") && *self.fail_main_write.lock().unwrap() {
                return Err(AuthError::new(AuthErrorKind::Store, "save failed"));
            }
            self.values
                .lock()
                .unwrap()
                .insert(user.to_owned(), secret.to_owned());
            Ok(())
        }
        fn erase(&self, user: &str) -> Result<(), AuthError> {
            self.values.lock().unwrap().remove(user);
            Ok(())
        }
    }

    fn oauth(access: String) -> Credential {
        Credential::OAuth(Tokens {
            access,
            refresh: None,
            expires_at: 9_999_999_999,
            account_label: None,
            account_id: None,
        })
    }

    #[test]
    fn long_access_token_survives_reopening_without_a_refresh_token() {
        let backend = Arc::new(Memory::default());
        let first = CredentialStore {
            backend: Box::new(Arc::clone(&backend)),
        };
        let original = oauth("🔐".repeat(1500));
        first
            .set(ProviderId::Anthropic, Mode::OAuth, &original)
            .unwrap();
        let reopened = CredentialStore {
            backend: Box::new(Arc::clone(&backend)),
        };
        assert_eq!(
            reopened.get(ProviderId::Anthropic, Mode::OAuth).unwrap(),
            Some(original)
        );
        reopened.delete(ProviderId::Anthropic, Mode::OAuth).unwrap();
        assert!(backend.values.lock().unwrap().is_empty());
    }

    #[test]
    fn a_failed_replacement_keeps_the_previous_sign_in() {
        let backend = Arc::new(Memory::default());
        let store = CredentialStore {
            backend: Box::new(Arc::clone(&backend)),
        };
        let original = oauth("previous".to_owned());
        store
            .set(ProviderId::Anthropic, Mode::OAuth, &original)
            .unwrap();
        *backend.fail_main_write.lock().unwrap() = true;
        assert!(
            store
                .set(ProviderId::Anthropic, Mode::OAuth, &oauth("x".repeat(4000)))
                .is_err()
        );
        assert_eq!(
            store.get(ProviderId::Anthropic, Mode::OAuth).unwrap(),
            Some(original)
        );
        assert_eq!(backend.values.lock().unwrap().len(), 1);
    }

    #[test]
    fn existing_single_entry_credentials_still_load() {
        let backend = Arc::new(Memory::default());
        backend.write("openai:oauth", r#"{"kind":"o_auth","access":"old-token","refresh":null,"expires_at":9999999999,"account_label":null,"account_id":null}"#).unwrap();
        let store = CredentialStore {
            backend: Box::new(backend),
        };
        assert_eq!(
            store.get(ProviderId::OpenAi, Mode::OAuth).unwrap(),
            Some(oauth("old-token".to_owned()))
        );
    }
}
