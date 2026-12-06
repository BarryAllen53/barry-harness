mod endpoints;
mod fingerprint;
mod loopback;
mod pkce;
mod refresh;
mod store;
mod token;

use std::{fmt, time::Duration};

use reqwest::Url;

use crate::{endpoints::Endpoints, loopback::Loopback};

pub use endpoints::ProviderId;
pub use fingerprint::{FingerprintSalt, account_fingerprint, compatible_fingerprint};
pub use refresh::{Refresher, TokenVault};
pub use store::{CompatCredential, Credential, CredentialStore, Mode, SignInState};
pub use token::Tokens;

pub const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthErrorKind {
    Timeout,
    StateMismatch,
    Provider,
    Network,
    Store,
    Configuration,
    Revoked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthError {
    pub kind: AuthErrorKind,
    pub message: String,
}

impl AuthError {
    pub fn new(kind: AuthErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(AuthErrorKind::Timeout, message)
    }

    pub fn state_mismatch() -> Self {
        Self::new(
            AuthErrorKind::StateMismatch,
            "the sign-in response did not match this request",
        )
    }

    pub fn provider(message: impl Into<String>) -> Self {
        Self::new(AuthErrorKind::Provider, message)
    }

    pub fn network(message: impl Into<String>) -> Self {
        Self::new(AuthErrorKind::Network, message)
    }

    pub fn configuration(message: impl Into<String>) -> Self {
        Self::new(AuthErrorKind::Configuration, message)
    }
}

impl fmt::Display for AuthError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for AuthError {}

pub struct Pending {
    endpoints: Endpoints,
    client_secret: Option<String>,
    verifier: String,
    state: String,
    redirect_uri: String,
    url: String,
    listener: Loopback,
}

impl Pending {
    pub async fn start(provider: ProviderId) -> Result<Self, AuthError> {
        let Some(endpoints) = endpoints::get(provider).copied() else {
            return Err(AuthError::new(
                AuthErrorKind::Provider,
                format!(
                    "{} has no sign-in here. Use an API key instead.",
                    provider.account_name()
                ),
            ));
        };
        let client_secret = endpoints.sign_in_secret()?;
        let pkce = pkce::generate();
        let state = pkce::random_token(24);
        let listener = Loopback::bind(endpoints.redirect.port, endpoints.redirect.path).await?;
        let redirect_uri = endpoints.redirect_uri(listener.port());
        let url = authorize_url(&endpoints, &redirect_uri, &state, &pkce.challenge);
        Ok(Self {
            endpoints,
            client_secret,
            verifier: pkce.verifier,
            state,
            redirect_uri,
            url,
            listener,
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub async fn wait(self, window: Duration) -> Result<Tokens, AuthError> {
        let mut listener = self.listener;
        let (code, mut stream) = listener.accept_code(&self.state, window).await?;
        let result = token::exchange(
            &self.endpoints,
            &code,
            &self.verifier,
            &self.redirect_uri,
            &self.state,
            self.client_secret.as_deref(),
        )
        .await;
        match &result {
            Ok(_) => loopback::respond_ok(&mut stream).await,
            Err(error) => loopback::respond_error(&mut stream, &error.message).await,
        }
        result
    }
}

fn authorize_url(
    endpoints: &Endpoints,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> String {
    let mut url = Url::parse(endpoints.authorize).expect("the authorize url is a constant");
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair("client_id", endpoints.client_id);
        query.append_pair("redirect_uri", redirect_uri);
        query.append_pair("scope", &endpoints.scopes.join(" "));
        query.append_pair("state", state);
        query.append_pair("code_challenge", challenge);
        query.append_pair("code_challenge_method", "S256");
        for (key, value) in endpoints.extra {
            query.append_pair(key, value);
        }
    }
    url.into()
}
