use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{
    Client, Url,
    header::{ACCEPT, CONTENT_TYPE},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;

use crate::mcp::oauth::{
    AuthServer, CALLBACK_PATH, Token, client, form_body, get_json, parse_auth_server, random_token,
    register, respond_error, respond_ok, wait_callback,
};

pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
const FILE_NAME: &str = "sso.json";
const EXPIRY_SKEW_SECS: u64 = 60;

static STORE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub signed_in: bool,
    pub expires_at: Option<u64>,
    pub issuer: String,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

pub fn store_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|base| PathBuf::from(base).join("BarryHarness").join(FILE_NAME))
}

fn read_store(store: &Path) -> HashMap<String, Token> {
    let Ok(text) = fs::read_to_string(store) else {
        return HashMap::new();
    };
    if text.len() > 512 * 1024 {
        return HashMap::new();
    }
    serde_json::from_str(&text).unwrap_or_default()
}

fn write_store(store: &Path, tokens: &HashMap<String, Token>) -> Result<(), String> {
    if let Some(parent) = store.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("the sign-in folder could not be created: {error}"))?;
    }
    let text = serde_json::to_string_pretty(tokens)
        .map_err(|error| format!("the sign-in store could not be encoded: {error}"))?;
    let temporary = store.with_extension("json.tmp");
    fs::write(&temporary, text)
        .map_err(|error| format!("the sign-in store could not be written: {error}"))?;
    fs::rename(&temporary, store)
        .map_err(|error| format!("the sign-in store could not be saved: {error}"))?;
    Ok(())
}

fn save_token(store: &Path, issuer: &str, token: Token) -> Result<(), String> {
    let _guard = STORE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut tokens = read_store(store);
    tokens.insert(issuer.to_owned(), token);
    write_store(store, &tokens)
}

fn expired(token: &Token) -> bool {
    token
        .expires_at
        .is_some_and(|expires_at| expires_at <= now_secs().saturating_add(EXPIRY_SKEW_SECS))
}

fn normalized(issuer: &str) -> String {
    issuer.trim().trim_end_matches('/').to_owned()
}

pub fn status_for(issuer: &str, store: &Path) -> Status {
    let issuer = normalized(issuer);
    let token = read_store(store).remove(&issuer);
    Status {
        signed_in: token.is_some(),
        expires_at: token.and_then(|token| token.expires_at),
        issuer,
    }
}

pub fn status() -> Status {
    let Some(store) = store_path() else {
        return Status {
            signed_in: false,
            expires_at: None,
            issuer: String::new(),
        };
    };
    let _guard = STORE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let tokens = read_store(&store);
    let mut entries: Vec<(&String, &Token)> = tokens.iter().collect();
    entries.sort_by(|left, right| left.0.cmp(right.0));
    match entries.first() {
        Some((issuer, token)) => Status {
            signed_in: true,
            expires_at: token.expires_at,
            issuer: (*issuer).clone(),
        },
        None => Status {
            signed_in: false,
            expires_at: None,
            issuer: String::new(),
        },
    }
}

pub fn sign_out() -> Result<(), String> {
    let store = store_path().ok_or("no application data folder is available")?;
    sign_out_at(&store)
}

fn sign_out_at(store: &Path) -> Result<(), String> {
    let _guard = STORE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    if !store.exists() {
        return Ok(());
    }
    write_store(store, &HashMap::new())
}

fn valid_issuer(issuer: &str) -> Result<Url, String> {
    let url = Url::parse(issuer.trim())
        .map_err(|error| format!("the identity provider URL is not valid: {error}"))?;
    if url.scheme() != "https" && url.scheme() != "http" {
        return Err("the identity provider URL must start with https://".to_owned());
    }
    if url.host_str().is_none() {
        return Err("the identity provider URL has no host".to_owned());
    }
    Ok(url)
}

async fn discover(client: &Client, issuer: &Url) -> Result<AuthServer, String> {
    let base = issuer.as_str().trim_end_matches('/');
    let mut last_error = String::new();
    for candidate in [
        format!("{base}/.well-known/openid-configuration"),
        format!("{base}/.well-known/oauth-authorization-server"),
    ] {
        match get_json(client, &candidate).await {
            Ok(Some(metadata)) => match parse_auth_server(&metadata) {
                Ok(server) => return Ok(server),
                Err(error) => last_error = error,
            },
            Ok(None) => {}
            Err(error) => last_error = error,
        }
    }
    if last_error.is_empty() {
        Err("the identity provider does not publish OpenID Connect settings at this URL".to_owned())
    } else {
        Err(format!(
            "the identity provider settings could not be read: {last_error}"
        ))
    }
}

pub async fn sign_in(
    issuer: &str,
    client_id: &str,
    scopes: &str,
    open: impl FnOnce(&str),
) -> Result<Status, String> {
    let store =
        store_path().ok_or("no application data folder is available to store the sign-in")?;
    sign_in_with(issuer, client_id, scopes, open, &store).await
}

pub async fn sign_in_with(
    issuer: &str,
    client_id: &str,
    scopes: &str,
    open: impl FnOnce(&str),
    store: &Path,
) -> Result<Status, String> {
    let issuer_url = valid_issuer(issuer)?;
    let issuer_key = normalized(issuer_url.as_str());
    let client = client()?;
    let server = discover(&client, &issuer_url).await?;
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|error| format!("cannot open a local sign-in listener: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("cannot read the local sign-in port: {error}"))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let configured = client_id.trim();
    let client_id = if configured.is_empty() {
        register(&client, &server, &redirect_uri).await?
    } else {
        configured.to_owned()
    };
    let verifier = random_token(32);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = random_token(24);
    let mut target = Url::parse(&server.authorization_endpoint)
        .map_err(|error| format!("the authorization endpoint is not a valid url: {error}"))?;
    let scope = scopes.trim();
    let scope = if scope.is_empty() {
        "openid profile email"
    } else {
        scope
    };
    {
        let mut query = target.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair("client_id", &client_id);
        query.append_pair("redirect_uri", &redirect_uri);
        query.append_pair("state", &state);
        query.append_pair("code_challenge", &challenge);
        query.append_pair("code_challenge_method", "S256");
        query.append_pair("scope", scope);
    }
    let target: String = target.into();
    open(&target);
    let (code, mut stream) = wait_callback(listener, &state, CALLBACK_TIMEOUT).await?;
    let outcome = exchange(
        &client,
        &server.token_endpoint,
        &code,
        &verifier,
        &redirect_uri,
        &client_id,
        scope,
    )
    .await;
    match &outcome {
        Ok(_) => respond_ok(&mut stream).await,
        Err(error) => respond_error(&mut stream, error).await,
    }
    let token = outcome?;
    save_token(store, &issuer_key, token.clone())?;
    Ok(Status {
        signed_in: true,
        expires_at: token.expires_at,
        issuer: issuer_key,
    })
}

async fn exchange(
    client: &Client,
    token_endpoint: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    client_id: &str,
    scope: &str,
) -> Result<Token, String> {
    let form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id),
        ("code_verifier", verifier),
    ];
    let value = token_request(client, token_endpoint, &form, "sign-in").await?;
    token_from(&value, token_endpoint, client_id, Some(scope.to_owned()))
}

async fn token_request(
    client: &Client,
    token_endpoint: &str,
    form: &[(&str, &str)],
    what: &str,
) -> Result<serde_json::Value, String> {
    let response = client
        .post(token_endpoint)
        .header(ACCEPT, "application/json")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(form_body(form))
        .send()
        .await
        .map_err(|error| {
            format!(
                "the token endpoint cannot be reached: {}",
                error.without_url()
            )
        })?;
    if !response.status().is_success() {
        return Err(format!(
            "the token endpoint refused the {what} ({})",
            response.status().as_u16()
        ));
    }
    let text = response
        .text()
        .await
        .map_err(|error| format!("the token answer is not valid: {}", error.without_url()))?;
    serde_json::from_str(&text).map_err(|error| format!("the token answer is not valid: {error}"))
}

fn token_from(
    value: &serde_json::Value,
    token_endpoint: &str,
    client_id: &str,
    scope: Option<String>,
) -> Result<Token, String> {
    let access_token = value
        .get("access_token")
        .and_then(serde_json::Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or("the identity provider did not return an access token")?
        .to_owned();
    let refresh_token = value
        .get("refresh_token")
        .and_then(serde_json::Value::as_str)
        .filter(|token| !token.is_empty())
        .map(str::to_owned);
    let expires_at = value
        .get("expires_in")
        .and_then(serde_json::Value::as_u64)
        .map(|seconds| now_secs().saturating_add(seconds));
    Ok(Token {
        access_token,
        refresh_token,
        expires_at,
        token_endpoint: token_endpoint.to_owned(),
        client_id: client_id.to_owned(),
        scope,
        resource: None,
    })
}

async fn refresh(client: &Client, token: &Token, refresh: &str) -> Result<Token, String> {
    let form = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh),
        ("client_id", token.client_id.as_str()),
    ];
    let value = token_request(client, &token.token_endpoint, &form, "renewal").await?;
    let mut renewed = token_from(
        &value,
        &token.token_endpoint,
        &token.client_id,
        token.scope.clone(),
    )?;
    if renewed.refresh_token.is_none() {
        renewed.refresh_token = Some(refresh.to_owned());
    }
    Ok(renewed)
}

pub async fn access_token(issuer: &str) -> Result<String, String> {
    let store = store_path().ok_or("no application data folder is available")?;
    access_token_at(issuer, &store).await
}

pub async fn access_token_at(issuer: &str, store: &Path) -> Result<String, String> {
    let key = normalized(issuer);
    let token = {
        let _guard = STORE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        read_store(store).remove(&key)
    };
    let Some(token) = token else {
        return Err(
            "No organization account is signed in. Sign in with single sign-on from Settings, then try again."
                .to_owned(),
        );
    };
    if !expired(&token) {
        return Ok(token.access_token.clone());
    }
    let Some(refresh_token) = token.refresh_token.clone() else {
        return Err(
            "The organization sign-in has expired. Sign in again from Settings.".to_owned(),
        );
    };
    let client = client()?;
    let renewed = refresh(&client, &token, &refresh_token)
        .await
        .map_err(|error| format!("The organization sign-in could not be renewed: {error}. Sign in again from Settings."))?;
    let access = renewed.access_token.clone();
    save_token(store, &key, renewed)?;
    Ok(access)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
    };

    use super::*;

    async fn read_http_request(
        stream: &mut tokio::net::TcpStream,
    ) -> Option<(String, String, String)> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 2048];
        let mut expected: Option<usize> = None;
        loop {
            let read = stream.read(&mut chunk).await.ok()?;
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if expected.is_none()
                && let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n")
            {
                let head = String::from_utf8_lossy(&buffer[..position]).to_lowercase();
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                expected = Some(position + 4 + length);
            }
            if expected.is_some_and(|total| buffer.len() >= total) {
                break;
            }
        }
        let text = String::from_utf8_lossy(&buffer).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let mut parts = head.lines().next().unwrap_or_default().split_whitespace();
        let method = parts.next()?.to_owned();
        let target = parts.next()?.to_owned();
        Some((method, target, body.to_owned()))
    }

    async fn answer(stream: &mut TcpStream, status: u16, body: &str) {
        let response = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
    }

    async fn fake_identity_provider(seen: Arc<Mutex<Vec<String>>>) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let Some((method, target, body)) = read_http_request(&mut stream).await else {
                    continue;
                };
                let base = format!("http://127.0.0.1:{port}");
                match (method.as_str(), target.as_str()) {
                    ("GET", "/.well-known/openid-configuration") => {
                        answer(
                            &mut stream,
                            200,
                            &serde_json::json!({
                                "authorization_endpoint": format!("{base}/authorize"),
                                "token_endpoint": format!("{base}/token")
                            })
                            .to_string(),
                        )
                        .await;
                    }
                    ("POST", "/token") => {
                        seen.lock().unwrap().push(body.clone());
                        if body.contains("grant_type=refresh_token") {
                            answer(
                                &mut stream,
                                200,
                                r#"{"access_token":"renewed-token","expires_in":3600}"#,
                            )
                            .await;
                        } else {
                            answer(
                                &mut stream,
                                200,
                                r#"{"access_token":"org-token","refresh_token":"org-refresh","expires_in":3600}"#,
                            )
                            .await;
                        }
                    }
                    _ => answer(&mut stream, 404, "{}").await,
                }
            }
        });
        port
    }

    #[tokio::test]
    async fn an_organization_sign_in_stores_and_renews_tokens() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let port = fake_identity_provider(Arc::clone(&seen)).await;
        let root = std::env::temp_dir().join(format!("bh-oidc-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = root.join("sso.json");
        let issuer = format!("http://127.0.0.1:{port}");
        let issuer_for = issuer.clone();
        let status = sign_in_with(&issuer, "barry-desktop", "openid profile email", |url| {
            let parsed = Url::parse(url).unwrap();
            let query: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
            assert_eq!(query.get("response_type").map(String::as_str), Some("code"));
            assert_eq!(query.get("client_id").map(String::as_str), Some("barry-desktop"));
            assert_eq!(query.get("code_challenge_method").map(String::as_str), Some("S256"));
            assert_eq!(query.get("scope").map(String::as_str), Some("openid profile email"));
            assert_ne!(query.get("code_challenge").unwrap(), "");
            let redirect = query.get("redirect_uri").unwrap().clone();
            let state = query.get("state").unwrap().clone();
            tokio::spawn(async move {
                let address = redirect
                    .trim_start_matches("http://")
                    .split('/')
                    .next()
                    .unwrap()
                    .to_owned();
                let mut stream = TcpStream::connect(address).await.unwrap();
                let request = format!(
                    "GET /callback?code=auth-code&state={state} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
                );
                stream.write_all(request.as_bytes()).await.unwrap();
                let mut answer = String::new();
                stream.read_to_string(&mut answer).await.unwrap();
                assert!(answer.contains("Sign-in finished"), "{answer}");
            });
        }, &store)
        .await
        .unwrap();
        assert!(status.signed_in);
        assert_eq!(status.issuer, issuer);
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].contains("code=auth-code"), "{}", requests[0]);
        assert!(requests[0].contains("code_verifier="), "{}", requests[0]);
        assert_eq!(access_token_at(&issuer, &store).await.unwrap(), "org-token");
        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "a fresh token is not renewed"
        );

        let mut tokens = read_store(&store);
        tokens.get_mut(&issuer).unwrap().expires_at = Some(now_secs() - 10);
        write_store(&store, &tokens).unwrap();
        assert_eq!(
            access_token_at(&issuer, &store).await.unwrap(),
            "renewed-token"
        );
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert!(seen.lock().unwrap()[1].contains("refresh_token=org-refresh"));
        let saved = read_store(&store);
        assert_eq!(saved[&issuer].refresh_token.as_deref(), Some("org-refresh"));
        assert!(status_for(&issuer, &store).signed_in);
        sign_out_at(&store).unwrap();
        assert!(!status_for(&issuer, &store).signed_in);
        assert!(access_token_at(&issuer_for, &store).await.is_err());
        fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn a_bad_issuer_and_a_missing_sign_in_fail_clearly() {
        assert!(valid_issuer("ftp://id.example.org").is_err());
        assert!(valid_issuer("not a url").is_err());
        let root = std::env::temp_dir().join(format!("bh-oidc-test-b-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = root.join("sso.json");
        let error = access_token_at("https://id.example.org", &store)
            .await
            .unwrap_err();
        assert!(error.contains("No organization account"), "{error}");
        assert!(!status_for("https://id.example.org", &store).signed_in);
    }
}
