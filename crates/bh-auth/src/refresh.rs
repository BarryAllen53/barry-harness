use tokio::sync::Mutex;

use crate::{
    AuthError, AuthErrorKind, Credential, CredentialStore, Mode, ProviderId, Tokens, endpoints,
    token,
};

const REFRESH_AHEAD_SECONDS: u64 = 120;

pub trait TokenVault: Send + Sync {
    fn load(&self, provider: ProviderId) -> Result<Option<Tokens>, AuthError>;
    fn save(&self, provider: ProviderId, tokens: &Tokens) -> Result<(), AuthError>;
}

impl TokenVault for CredentialStore {
    fn load(&self, provider: ProviderId) -> Result<Option<Tokens>, AuthError> {
        match self.get(provider, Mode::OAuth)? {
            Some(Credential::OAuth(tokens)) => Ok(Some(tokens)),
            Some(Credential::ApiKey(_)) | None => Ok(None),
        }
    }

    fn save(&self, provider: ProviderId, tokens: &Tokens) -> Result<(), AuthError> {
        self.set(provider, Mode::OAuth, &Credential::OAuth(tokens.clone()))
    }
}

pub struct Refresher {
    token_url: Option<String>,
    slots: [Mutex<Option<Tokens>>; 3],
}

impl Default for Refresher {
    fn default() -> Self {
        Self::new()
    }
}

impl Refresher {
    pub fn new() -> Self {
        Self {
            token_url: None,
            slots: Default::default(),
        }
    }

    pub fn with_token_url(token_url: impl Into<String>) -> Self {
        Self {
            token_url: Some(token_url.into()),
            slots: Default::default(),
        }
    }

    pub async fn tokens(
        &self,
        vault: &dyn TokenVault,
        provider: ProviderId,
    ) -> Result<Option<Tokens>, AuthError> {
        let mut slot = self.slot(provider).lock().await;
        let Some(current) = current(slot.as_ref(), vault, provider)? else {
            return Ok(None);
        };
        let now = token::now_secs();
        if usable_until(&current, now + REFRESH_AHEAD_SECONDS) {
            *slot = Some(current.clone());
            return Ok(Some(current));
        }
        match self.exchange(vault, provider, &current).await {
            Ok(fresh) => {
                *slot = Some(fresh.clone());
                Ok(Some(fresh))
            }
            Err(error) if error.kind == AuthErrorKind::Network && usable_until(&current, now) => {
                *slot = Some(current.clone());
                Ok(Some(current))
            }
            Err(error) => Err(error),
        }
    }

    pub async fn renew(
        &self,
        vault: &dyn TokenVault,
        provider: ProviderId,
        rejected: &Tokens,
    ) -> Result<Tokens, AuthError> {
        let mut slot = self.slot(provider).lock().await;
        let Some(current) = current(slot.as_ref(), vault, provider)? else {
            return Err(revoked(provider));
        };
        if current.access != rejected.access
            && usable_until(&current, token::now_secs() + REFRESH_AHEAD_SECONDS)
        {
            return Ok(current);
        }
        let fresh = self.exchange(vault, provider, &current).await?;
        *slot = Some(fresh.clone());
        Ok(fresh)
    }

    pub async fn forget(&self, provider: ProviderId) {
        *self.slot(provider).lock().await = None;
    }

    fn slot(&self, provider: ProviderId) -> &Mutex<Option<Tokens>> {
        match provider {
            ProviderId::Anthropic => &self.slots[0],
            ProviderId::OpenAi => &self.slots[1],
            ProviderId::Gemini => &self.slots[2],
        }
    }

    async fn exchange(
        &self,
        vault: &dyn TokenVault,
        provider: ProviderId,
        current: &Tokens,
    ) -> Result<Tokens, AuthError> {
        let Some(refresh_token) = current.refresh.as_deref() else {
            return Err(revoked(provider));
        };
        let endpoints = endpoints::get(provider);
        let token_url = self.token_url.as_deref().unwrap_or(endpoints.token);
        let refreshed = token::refresh(endpoints, token_url, refresh_token)
            .await
            .map_err(|error| match error.kind {
                AuthErrorKind::Provider => revoked(provider),
                _ => error,
            })?;
        let merged = Tokens {
            account_label: refreshed
                .account_label
                .or_else(|| current.account_label.clone()),
            account_id: refreshed.account_id.or_else(|| current.account_id.clone()),
            ..refreshed
        };
        if let Err(error) = vault.save(provider, &merged) {
            tracing::warn!(
                provider = ?provider,
                kind = ?error.kind,
                "the refreshed sign-in could not be saved, it is kept for this session"
            );
        }
        Ok(merged)
    }
}

fn current(
    slot: Option<&Tokens>,
    vault: &dyn TokenVault,
    provider: ProviderId,
) -> Result<Option<Tokens>, AuthError> {
    match slot {
        Some(tokens) => Ok(Some(tokens.clone())),
        None => vault.load(provider),
    }
}

fn usable_until(tokens: &Tokens, moment: u64) -> bool {
    !tokens.access.is_empty() && tokens.expires_at > moment
}

fn revoked(provider: ProviderId) -> AuthError {
    AuthError::new(
        AuthErrorKind::Revoked,
        format!(
            "The {} sign-in has expired or was revoked. Sign in again.",
            provider.account_name()
        ),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::{Refresher, TokenVault};
    use crate::{AuthError, AuthErrorKind, ProviderId, Tokens, token::now_secs};

    struct MemoryVault {
        tokens: Mutex<Option<Tokens>>,
        saves: AtomicUsize,
    }

    impl MemoryVault {
        fn holding(tokens: Tokens) -> Self {
            Self {
                tokens: Mutex::new(Some(tokens)),
                saves: AtomicUsize::new(0),
            }
        }
    }

    impl TokenVault for MemoryVault {
        fn load(&self, _provider: ProviderId) -> Result<Option<Tokens>, AuthError> {
            Ok(self.tokens.lock().unwrap().clone())
        }

        fn save(&self, _provider: ProviderId, tokens: &Tokens) -> Result<(), AuthError> {
            self.saves.fetch_add(1, Ordering::SeqCst);
            *self.tokens.lock().unwrap() = Some(tokens.clone());
            Ok(())
        }
    }

    fn tokens(access: &str, expires_in: i64) -> Tokens {
        Tokens {
            access: access.to_owned(),
            refresh: Some("refresh-1".to_owned()),
            expires_at: now_secs().saturating_add_signed(expires_in),
            account_label: Some("person".to_owned()),
            account_id: Some("account".to_owned()),
        }
    }

    async fn token_server(status: &'static str, body: &'static str) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                counter.fetch_add(1, Ordering::SeqCst);
                let mut buffer = [0_u8; 4096];
                let _ = socket.read(&mut buffer).await;
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        (url, hits)
    }

    const FRESH: &str =
        r#"{"access_token":"access-2","refresh_token":"refresh-2","expires_in":3600}"#;

    #[tokio::test]
    async fn a_token_that_is_still_fresh_is_used_without_a_request() {
        let (url, hits) = token_server("200 OK", FRESH).await;
        let refresher = Refresher::with_token_url(url);
        let vault = MemoryVault::holding(tokens("access-1", 3_600));
        let got = refresher
            .tokens(&vault, ProviderId::OpenAi)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.access, "access-1");
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_token_close_to_expiry_is_refreshed_and_saved() {
        let (url, hits) = token_server("200 OK", FRESH).await;
        let refresher = Refresher::with_token_url(url);
        let vault = MemoryVault::holding(tokens("access-1", 60));
        let got = refresher
            .tokens(&vault, ProviderId::OpenAi)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.access, "access-2");
        assert_eq!(got.refresh.as_deref(), Some("refresh-2"));
        assert_eq!(got.account_id.as_deref(), Some("account"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(vault.saves.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn concurrent_callers_share_one_refresh() {
        let (url, hits) = token_server("200 OK", FRESH).await;
        let refresher = Refresher::with_token_url(url);
        let vault = MemoryVault::holding(tokens("access-1", -10));
        let (first, second) = tokio::join!(
            refresher.tokens(&vault, ProviderId::Anthropic),
            refresher.tokens(&vault, ProviderId::Anthropic)
        );
        assert_eq!(first.unwrap().unwrap().access, "access-2");
        assert_eq!(second.unwrap().unwrap().access, "access-2");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_rejected_token_is_renewed_once_for_every_caller() {
        let (url, hits) = token_server("200 OK", FRESH).await;
        let refresher = Refresher::with_token_url(url);
        let rejected = tokens("access-1", 3_600);
        let vault = MemoryVault::holding(rejected.clone());
        let renewed = refresher
            .renew(&vault, ProviderId::OpenAi, &rejected)
            .await
            .unwrap();
        assert_eq!(renewed.access, "access-2");
        let again = refresher
            .renew(&vault, ProviderId::OpenAi, &rejected)
            .await
            .unwrap();
        assert_eq!(again.access, "access-2");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_refused_refresh_asks_for_a_new_sign_in() {
        let (url, _) = token_server("400 Bad Request", r#"{"error":"invalid_grant"}"#).await;
        let refresher = Refresher::with_token_url(url);
        let vault = MemoryVault::holding(tokens("access-1", -10));
        let error = refresher
            .tokens(&vault, ProviderId::OpenAi)
            .await
            .unwrap_err();
        assert_eq!(error.kind, AuthErrorKind::Revoked);
        assert!(error.message.contains("Sign in again"));
        assert!(!error.message.contains("refresh-1"));
    }

    #[tokio::test]
    async fn a_sign_in_without_a_refresh_token_asks_for_a_new_sign_in_once_expired() {
        let refresher = Refresher::with_token_url("http://127.0.0.1:9/token");
        let mut expired = tokens("access-1", -10);
        expired.refresh = None;
        let vault = MemoryVault::holding(expired);
        let error = refresher
            .tokens(&vault, ProviderId::Anthropic)
            .await
            .unwrap_err();
        assert_eq!(error.kind, AuthErrorKind::Revoked);
    }

    #[tokio::test]
    async fn a_passing_outage_keeps_a_token_that_has_not_expired_yet() {
        let (url, _) = token_server("503 Service Unavailable", "{}").await;
        let refresher = Refresher::with_token_url(url);
        let vault = MemoryVault::holding(tokens("access-1", 60));
        let got = refresher
            .tokens(&vault, ProviderId::OpenAi)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.access, "access-1");
    }

    #[tokio::test]
    async fn a_passing_outage_with_an_expired_token_is_a_network_error() {
        let (url, _) = token_server("503 Service Unavailable", "{}").await;
        let refresher = Refresher::with_token_url(url);
        let vault = MemoryVault::holding(tokens("access-1", -10));
        let error = refresher
            .tokens(&vault, ProviderId::OpenAi)
            .await
            .unwrap_err();
        assert_eq!(error.kind, AuthErrorKind::Network);
    }

    #[tokio::test]
    async fn forgetting_a_provider_reads_the_vault_again() {
        let (url, _) = token_server("200 OK", FRESH).await;
        let refresher = Refresher::with_token_url(url);
        let vault = MemoryVault::holding(tokens("access-1", 3_600));
        refresher.tokens(&vault, ProviderId::Gemini).await.unwrap();
        *vault.tokens.lock().unwrap() = Some(tokens("access-9", 3_600));
        refresher.forget(ProviderId::Gemini).await;
        let got = refresher
            .tokens(&vault, ProviderId::Gemini)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.access, "access-9");
        *vault.tokens.lock().unwrap() = None;
        refresher.forget(ProviderId::Gemini).await;
        assert!(
            refresher
                .tokens(&vault, ProviderId::Gemini)
                .await
                .unwrap()
                .is_none()
        );
    }
}
