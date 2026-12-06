use std::sync::atomic::{AtomicBool, Ordering};

use tokio::{runtime::RuntimeFlavor, sync::Mutex};

use crate::{
    AuthError, AuthErrorKind, Credential, CredentialStore, Mode, ProviderId, Tokens, endpoints,
    token,
};

const REFRESH_AHEAD_SECONDS: u64 = 120;

pub trait TokenVault: Send + Sync {
    fn load(&self, provider: ProviderId) -> Result<Option<Tokens>, AuthError>;
    fn save(&self, provider: ProviderId, tokens: &Tokens) -> Result<(), AuthError>;
    fn delete(&self, provider: ProviderId) -> Result<(), AuthError>;
}

fn off_the_worker<R>(work: impl FnOnce() -> R) -> R {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(work)
        }
        _ => work(),
    }
}

impl TokenVault for CredentialStore {
    fn load(&self, provider: ProviderId) -> Result<Option<Tokens>, AuthError> {
        match off_the_worker(|| self.get(provider, Mode::OAuth))? {
            Some(Credential::OAuth(tokens)) => Ok(Some(tokens)),
            Some(Credential::ApiKey(_)) | None => Ok(None),
        }
    }

    fn save(&self, provider: ProviderId, tokens: &Tokens) -> Result<(), AuthError> {
        off_the_worker(|| self.set(provider, Mode::OAuth, &Credential::OAuth(tokens.clone())))
    }

    fn delete(&self, provider: ProviderId) -> Result<(), AuthError> {
        off_the_worker(|| CredentialStore::delete(self, provider, Mode::OAuth))
    }
}

#[derive(Default)]
struct Slot {
    tokens: Option<Tokens>,
    revoked: Option<Tokens>,
}

impl Slot {
    fn current(
        &self,
        vault: &dyn TokenVault,
        provider: ProviderId,
    ) -> Result<Option<Tokens>, AuthError> {
        match &self.tokens {
            Some(tokens) => Ok(Some(tokens.clone())),
            None => vault.load(provider),
        }
    }

    fn known_revoked(&self, current: &Tokens) -> bool {
        self.revoked.as_ref() == Some(current)
    }

    fn remember(&mut self, current: Tokens, error: &AuthError) {
        if error.kind == AuthErrorKind::Revoked {
            self.tokens = None;
            self.revoked = Some(current);
        }
    }
}

pub struct Refresher {
    token_url: Option<String>,
    client_secret: Option<String>,
    slots: [Mutex<Slot>; 3],
    revoked: [AtomicBool; 3],
}

impl Default for Refresher {
    fn default() -> Self {
        Self::new()
    }
}

fn index(provider: ProviderId) -> usize {
    match provider {
        ProviderId::Anthropic => 0,
        ProviderId::OpenAi => 1,
        ProviderId::Gemini => 2,
    }
}

impl Refresher {
    pub fn new() -> Self {
        Self {
            token_url: None,
            client_secret: None,
            slots: Default::default(),
            revoked: Default::default(),
        }
    }

    pub fn with_token_url(token_url: impl Into<String>) -> Self {
        Self {
            token_url: Some(token_url.into()),
            ..Self::new()
        }
    }

    #[must_use]
    pub fn with_client_secret(mut self, client_secret: impl Into<String>) -> Self {
        self.client_secret = Some(client_secret.into());
        self
    }

    pub async fn tokens(
        &self,
        vault: &dyn TokenVault,
        provider: ProviderId,
    ) -> Result<Option<Tokens>, AuthError> {
        if endpoints::get(provider).is_none() {
            return Ok(None);
        }
        let mut slot = self.slots[index(provider)].lock().await;
        let outcome = self.usable(&mut slot, vault, provider).await;
        self.note(provider, outcome.as_ref().map(|_| ()));
        outcome
    }

    async fn usable(
        &self,
        slot: &mut Slot,
        vault: &dyn TokenVault,
        provider: ProviderId,
    ) -> Result<Option<Tokens>, AuthError> {
        let Some(current) = slot.current(vault, provider)? else {
            slot.revoked = None;
            return Ok(None);
        };
        if slot.known_revoked(&current) {
            return Err(revoked(provider));
        }
        let now = token::now_secs();
        if usable_until(&current, now + REFRESH_AHEAD_SECONDS) {
            slot.tokens = Some(current.clone());
            return Ok(Some(current));
        }
        match self.exchange(vault, provider, &current).await {
            Ok(fresh) => {
                slot.tokens = Some(fresh.clone());
                Ok(Some(fresh))
            }
            Err(error) if error.kind == AuthErrorKind::Network && usable_until(&current, now) => {
                slot.tokens = Some(current.clone());
                Ok(Some(current))
            }
            Err(error) => {
                slot.remember(current, &error);
                Err(error)
            }
        }
    }

    pub async fn renew(
        &self,
        vault: &dyn TokenVault,
        provider: ProviderId,
        rejected: &Tokens,
    ) -> Result<Tokens, AuthError> {
        let mut slot = self.slots[index(provider)].lock().await;
        let outcome = self.renewed(&mut slot, vault, provider, rejected).await;
        self.note(provider, outcome.as_ref().map(|_| ()));
        outcome
    }

    async fn renewed(
        &self,
        slot: &mut Slot,
        vault: &dyn TokenVault,
        provider: ProviderId,
        rejected: &Tokens,
    ) -> Result<Tokens, AuthError> {
        let Some(current) = slot.current(vault, provider)? else {
            return Err(revoked(provider));
        };
        if slot.known_revoked(&current) {
            return Err(revoked(provider));
        }
        if current.access != rejected.access
            && usable_until(&current, token::now_secs() + REFRESH_AHEAD_SECONDS)
        {
            return Ok(current);
        }
        match self.exchange(vault, provider, &current).await {
            Ok(fresh) => {
                slot.tokens = Some(fresh.clone());
                Ok(fresh)
            }
            Err(error) => {
                slot.remember(current, &error);
                Err(error)
            }
        }
    }

    pub async fn replace(
        &self,
        vault: &dyn TokenVault,
        provider: ProviderId,
        tokens: Option<&Tokens>,
    ) -> Result<(), AuthError> {
        let mut slot = self.slots[index(provider)].lock().await;
        *slot = Slot::default();
        match tokens {
            Some(tokens) => vault.save(provider, tokens)?,
            None => vault.delete(provider)?,
        }
        slot.tokens = tokens.cloned();
        self.revoked[index(provider)].store(false, Ordering::SeqCst);
        Ok(())
    }

    pub fn is_revoked(&self, provider: ProviderId) -> bool {
        self.revoked[index(provider)].load(Ordering::SeqCst)
    }

    fn note(&self, provider: ProviderId, outcome: Result<(), &AuthError>) {
        let flag = &self.revoked[index(provider)];
        match outcome {
            Ok(()) => flag.store(false, Ordering::SeqCst),
            Err(error) if error.kind == AuthErrorKind::Revoked => {
                flag.store(true, Ordering::SeqCst);
            }
            Err(_) => {}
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
        let Some(endpoints) = endpoints::get(provider) else {
            return Err(revoked(provider));
        };
        let token_url = self.token_url.as_deref().unwrap_or(endpoints.token);
        let client_secret = match &self.client_secret {
            Some(secret) => Some(secret.clone()),
            None => endpoints.refresh_secret()?,
        };
        let refreshed = token::refresh(
            endpoints,
            token_url,
            refresh_token,
            client_secret.as_deref(),
        )
        .await
        .map_err(|error| match error.kind {
            AuthErrorKind::Provider => revoked(provider),
            _ => error,
        })?;
        let merged = Tokens {
            access: refreshed.access,
            refresh: refreshed.refresh.or_else(|| current.refresh.clone()),
            expires_at: refreshed.expires_at,
            account_label: refreshed
                .account_label
                .or_else(|| current.account_label.clone()),
            account_id: refreshed.account_id.or_else(|| current.account_id.clone()),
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
        sync::Notify,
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

        fn delete(&self, _provider: ProviderId) -> Result<(), AuthError> {
            *self.tokens.lock().unwrap() = None;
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

    const REFUSED: &str = r#"{"error":"invalid_grant"}"#;
    const FRESH: &str =
        r#"{"access_token":"access-2","refresh_token":"refresh-2","expires_in":3600}"#;
    const KEPT_REFRESH: &str = r#"{"access_token":"access-2","expires_in":3600}"#;

    #[tokio::test]
    async fn a_token_that_is_still_fresh_is_used_without_a_request() {
        let (url, hits) = token_server("200 OK", FRESH).await;
        let refresher = Refresher::with_token_url(url).with_client_secret("test-secret");
        let vault = MemoryVault::holding(tokens("access-1", 3_600));
        let got = refresher
            .tokens(&vault, ProviderId::Gemini)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.access, "access-1");
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_token_close_to_expiry_is_refreshed_and_saved() {
        let (url, hits) = token_server("200 OK", FRESH).await;
        let refresher = Refresher::with_token_url(url).with_client_secret("test-secret");
        let vault = MemoryVault::holding(tokens("access-1", 60));
        let got = refresher
            .tokens(&vault, ProviderId::Gemini)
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
    async fn a_renewal_without_a_new_refresh_token_keeps_the_old_one() {
        let (url, hits) = token_server("200 OK", KEPT_REFRESH).await;
        let refresher = Refresher::with_token_url(url).with_client_secret("test-secret");
        let vault = MemoryVault::holding(tokens("access-1", 60));
        let got = refresher
            .tokens(&vault, ProviderId::Gemini)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.access, "access-2");
        assert_eq!(got.refresh.as_deref(), Some("refresh-1"));
        let saved = vault.tokens.lock().unwrap().clone().unwrap();
        assert_eq!(saved.refresh.as_deref(), Some("refresh-1"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn concurrent_callers_share_one_refresh() {
        let (url, hits) = token_server("200 OK", FRESH).await;
        let refresher = Refresher::with_token_url(url).with_client_secret("test-secret");
        let vault = MemoryVault::holding(tokens("access-1", -10));
        let (first, second) = tokio::join!(
            refresher.tokens(&vault, ProviderId::Gemini),
            refresher.tokens(&vault, ProviderId::Gemini)
        );
        assert_eq!(first.unwrap().unwrap().access, "access-2");
        assert_eq!(second.unwrap().unwrap().access, "access-2");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_rejected_token_is_renewed_once_for_every_caller() {
        let (url, hits) = token_server("200 OK", FRESH).await;
        let refresher = Refresher::with_token_url(url).with_client_secret("test-secret");
        let rejected = tokens("access-1", 3_600);
        let vault = MemoryVault::holding(rejected.clone());
        let renewed = refresher
            .renew(&vault, ProviderId::Gemini, &rejected)
            .await
            .unwrap();
        assert_eq!(renewed.access, "access-2");
        let again = refresher
            .renew(&vault, ProviderId::Gemini, &rejected)
            .await
            .unwrap();
        assert_eq!(again.access, "access-2");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_refused_refresh_asks_for_a_new_sign_in() {
        let (url, _) = token_server("400 Bad Request", r#"{"error":"invalid_grant"}"#).await;
        let refresher = Refresher::with_token_url(url).with_client_secret("test-secret");
        let vault = MemoryVault::holding(tokens("access-1", -10));
        let error = refresher
            .tokens(&vault, ProviderId::Gemini)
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
            .tokens(&vault, ProviderId::Gemini)
            .await
            .unwrap_err();
        assert_eq!(error.kind, AuthErrorKind::Revoked);
    }

    #[tokio::test]
    async fn a_passing_outage_keeps_a_token_that_has_not_expired_yet() {
        let (url, _) = token_server("503 Service Unavailable", "{}").await;
        let refresher = Refresher::with_token_url(url).with_client_secret("test-secret");
        let vault = MemoryVault::holding(tokens("access-1", 60));
        let got = refresher
            .tokens(&vault, ProviderId::Gemini)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.access, "access-1");
    }

    #[tokio::test]
    async fn a_passing_outage_with_an_expired_token_is_a_network_error() {
        let (url, _) = token_server("503 Service Unavailable", "{}").await;
        let refresher = Refresher::with_token_url(url).with_client_secret("test-secret");
        let vault = MemoryVault::holding(tokens("access-1", -10));
        let error = refresher
            .tokens(&vault, ProviderId::Gemini)
            .await
            .unwrap_err();
        assert_eq!(error.kind, AuthErrorKind::Network);
    }

    #[tokio::test]
    async fn replacing_a_sign_in_is_what_the_next_caller_reads() {
        let (url, _) = token_server("200 OK", FRESH).await;
        let refresher = Refresher::with_token_url(url).with_client_secret("test-secret");
        let vault = MemoryVault::holding(tokens("access-1", 3_600));
        refresher.tokens(&vault, ProviderId::Gemini).await.unwrap();
        refresher
            .replace(&vault, ProviderId::Gemini, Some(&tokens("access-9", 3_600)))
            .await
            .unwrap();
        let got = refresher
            .tokens(&vault, ProviderId::Gemini)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.access, "access-9");
        refresher
            .replace(&vault, ProviderId::Gemini, None)
            .await
            .unwrap();
        assert!(vault.tokens.lock().unwrap().is_none());
        assert!(
            refresher
                .tokens(&vault, ProviderId::Gemini)
                .await
                .unwrap()
                .is_none()
        );
    }

    async fn held_token_server() -> (String, Arc<AtomicUsize>, Arc<Notify>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(Notify::new());
        let counter = Arc::clone(&hits);
        let gate = Arc::clone(&release);
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = [0_u8; 4096];
            assert!(socket.read(&mut buffer).await.unwrap() > 0);
            counter.fetch_add(1, Ordering::SeqCst);
            gate.notified().await;
            let response = format!(
                "HTTP/1.1 200 OK
content-type: application/json
content-length: {}
connection: close

{FRESH}",
                FRESH.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        });
        (url, hits, release)
    }

    async fn while_a_refresh_is_in_flight(replacement: Option<Tokens>) -> MemoryVault {
        let (url, hits, release) = held_token_server().await;
        let refresher = Arc::new(Refresher::with_token_url(url).with_client_secret("test-secret"));
        let vault = Arc::new(MemoryVault::holding(tokens("access-old", -10)));
        let refreshing = {
            let refresher = Arc::clone(&refresher);
            let vault = Arc::clone(&vault);
            tokio::spawn(async move {
                refresher
                    .tokens(vault.as_ref(), ProviderId::Gemini)
                    .await
                    .unwrap()
            })
        };
        while hits.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        let replacing = {
            let refresher = Arc::clone(&refresher);
            let vault = Arc::clone(&vault);
            tokio::spawn(async move {
                refresher
                    .replace(vault.as_ref(), ProviderId::Gemini, replacement.as_ref())
                    .await
                    .unwrap();
            })
        };
        tokio::task::yield_now().await;
        release.notify_one();
        refreshing.await.unwrap();
        replacing.await.unwrap();
        let after = refresher
            .tokens(vault.as_ref(), ProviderId::Gemini)
            .await
            .unwrap();
        assert_eq!(
            after.map(|tokens| tokens.access),
            vault
                .tokens
                .lock()
                .unwrap()
                .clone()
                .map(|tokens| tokens.access)
        );
        Arc::into_inner(vault).unwrap()
    }

    #[tokio::test]
    async fn signing_out_during_a_refresh_stays_signed_out() {
        let vault = while_a_refresh_is_in_flight(None).await;
        assert!(vault.tokens.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn signing_in_elsewhere_during_a_refresh_keeps_the_new_account() {
        let mut other = tokens("access-other", 3_600);
        other.account_id = Some("other-account".to_owned());
        let vault = while_a_refresh_is_in_flight(Some(other)).await;
        let kept = vault.tokens.lock().unwrap().clone().unwrap();
        assert_eq!(kept.access, "access-other");
        assert_eq!(kept.account_id.as_deref(), Some("other-account"));
    }

    #[tokio::test]
    async fn a_revoked_sign_in_is_not_sent_to_the_token_endpoint_again() {
        let (url, hits) = token_server("400 Bad Request", REFUSED).await;
        let refresher = Refresher::with_token_url(url).with_client_secret("test-secret");
        let vault = MemoryVault::holding(tokens("access-1", -10));
        for _ in 0..3 {
            let error = refresher
                .tokens(&vault, ProviderId::Gemini)
                .await
                .unwrap_err();
            assert_eq!(error.kind, AuthErrorKind::Revoked);
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let mut elsewhere = tokens("access-2", -10);
        elsewhere.refresh = Some("refresh-2".to_owned());
        *vault.tokens.lock().unwrap() = Some(elsewhere);
        refresher
            .tokens(&vault, ProviderId::Gemini)
            .await
            .unwrap_err();
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_rejected_token_whose_renewal_is_refused_stays_revoked() {
        let (url, hits) = token_server("400 Bad Request", REFUSED).await;
        let refresher = Refresher::with_token_url(url).with_client_secret("test-secret");
        let rejected = tokens("access-1", 3_600);
        let vault = MemoryVault::holding(rejected.clone());
        let error = refresher
            .renew(&vault, ProviderId::Gemini, &rejected)
            .await
            .unwrap_err();
        assert_eq!(error.kind, AuthErrorKind::Revoked);
        assert!(refresher.is_revoked(ProviderId::Gemini));
        let again = refresher
            .tokens(&vault, ProviderId::Gemini)
            .await
            .unwrap_err();
        assert_eq!(again.kind, AuthErrorKind::Revoked);
        assert!(refresher.is_revoked(ProviderId::Gemini));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_revoked_sign_in_is_remembered_until_it_is_replaced() {
        let (url, _) = token_server("400 Bad Request", r#"{"error":"invalid_grant"}"#).await;
        let refresher = Refresher::with_token_url(url).with_client_secret("test-secret");
        let vault = MemoryVault::holding(tokens("access-1", -10));
        assert!(!refresher.is_revoked(ProviderId::Gemini));
        refresher
            .tokens(&vault, ProviderId::Gemini)
            .await
            .unwrap_err();
        assert!(refresher.is_revoked(ProviderId::Gemini));
        assert!(!refresher.is_revoked(ProviderId::Anthropic));
        refresher
            .replace(&vault, ProviderId::Gemini, Some(&tokens("access-2", 3_600)))
            .await
            .unwrap();
        assert!(!refresher.is_revoked(ProviderId::Gemini));
    }
}
