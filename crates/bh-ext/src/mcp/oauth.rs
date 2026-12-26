use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use bh_types::{McpServerSpec, McpTransport, McpVar};
use rand::RngExt;
use reqwest::{
    Client, Url,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

use crate::ExtError;

pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
pub(crate) const CALLBACK_PATH: &str = "/callback";
const EXPIRY_SKEW_SECS: u64 = 60;
const MAX_STORE_BYTES: u64 = 512 * 1024;
const CLIENT_NAME: &str = "Barry Harness";
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

static STORE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_field_names)]
pub struct Token {
    pub(crate) access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expires_at: Option<u64>,
    pub(crate) token_endpoint: String,
    pub(crate) client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) resource: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthStatus {
    pub signed_in: bool,
    pub expires_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AuthServer {
    pub(crate) authorization_endpoint: String,
    pub(crate) token_endpoint: String,
    pub(crate) registration_endpoint: Option<String>,
    pub(crate) scopes: Option<String>,
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

pub fn store_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|base| {
        PathBuf::from(base)
            .join("BarryHarness")
            .join("mcp-oauth.json")
    })
}

pub fn load(store: &Path) -> HashMap<String, Token> {
    let _guard = STORE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    read_store(store)
}

fn read_store(store: &Path) -> HashMap<String, Token> {
    let Ok(metadata) = fs::metadata(store) else {
        return HashMap::new();
    };
    if metadata.len() > MAX_STORE_BYTES {
        tracing::warn!("the mcp sign-in store is too large and was ignored");
        return HashMap::new();
    }
    let Ok(text) = fs::read_to_string(store) else {
        return HashMap::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn write_store(store: &Path, tokens: &HashMap<String, Token>) -> Result<(), String> {
    if let Some(parent) = store.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("the sign-in store folder could not be created: {error}"))?;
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

fn save_token(store: &Path, server_id: &str, token: Token) -> Result<(), String> {
    let _guard = STORE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut tokens = read_store(store);
    tokens.insert(server_id.to_owned(), token);
    write_store(store, &tokens)
}

pub fn sign_out(server_id: &str) -> Result<(), String> {
    let path = store_path().ok_or("no application data folder is available")?;
    let _guard = STORE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut tokens = read_store(&path);
    if tokens.remove(server_id).is_some() {
        write_store(&path, &tokens)?;
    }
    Ok(())
}

pub fn status(server_id: &str) -> OAuthStatus {
    let token = store_path().and_then(|path| load(&path).remove(server_id));
    OAuthStatus {
        signed_in: token.is_some(),
        expires_at: token.and_then(|token| token.expires_at),
    }
}

fn expired(token: &Token) -> bool {
    token
        .expires_at
        .is_some_and(|expires_at| expires_at <= now_secs().saturating_add(EXPIRY_SKEW_SECS))
}

fn display_name(spec: &McpServerSpec) -> &str {
    if spec.name.is_empty() {
        &spec.id
    } else {
        &spec.name
    }
}

pub(crate) fn client() -> Result<Client, String> {
    Client::builder()
        .timeout(HTTP_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| format!("the sign-in client could not be built: {error}"))
}

pub async fn attach(spec: &mut McpServerSpec) -> Result<(), ExtError> {
    if !spec.oauth {
        return Ok(());
    }
    if spec.transport != McpTransport::Http {
        return Err(ExtError::Unavailable(
            "OAuth sign-in works only with an http MCP server.".to_owned(),
        ));
    }
    let Some(path) = store_path() else {
        return Err(ExtError::Unavailable(
            "No application data folder is available to store the MCP sign-in.".to_owned(),
        ));
    };
    let Some(mut token) = load(&path).remove(&spec.id) else {
        return Err(ExtError::Unavailable(format!(
            "The MCP server \"{}\" signs in with OAuth, but no account is connected yet. Sign in from Settings, then sync again.",
            display_name(spec)
        )));
    };
    if expired(&token) {
        let Some(refresh) = token.refresh_token.clone() else {
            return Err(ExtError::Unavailable(format!(
                "The sign-in for the MCP server \"{}\" has expired. Sign in again from Settings.",
                display_name(spec)
            )));
        };
        let client = client().map_err(ExtError::Unavailable)?;
        token = refresh_token(&client, &token, &refresh)
            .await
            .map_err(|error| {
                ExtError::Unavailable(format!(
                    "The sign-in for the MCP server \"{}\" could not be renewed: {error}. Sign in again from Settings.",
                    display_name(spec)
                ))
            })?;
        save_token(&path, &spec.id, token.clone()).map_err(ExtError::Unavailable)?;
    }
    apply_bearer(&mut spec.headers, &token.access_token);
    Ok(())
}

pub async fn authorize(
    spec: &McpServerSpec,
    open: impl FnOnce(&str),
) -> Result<OAuthStatus, String> {
    let path =
        store_path().ok_or("no application data folder is available to store the sign-in")?;
    authorize_with(spec, open, &path).await
}

pub async fn authorize_with(
    spec: &McpServerSpec,
    open: impl FnOnce(&str),
    store: &Path,
) -> Result<OAuthStatus, String> {
    if spec.transport != McpTransport::Http {
        return Err("OAuth sign-in works only with an http MCP server.".to_owned());
    }
    let url =
        Url::parse(&spec.url).map_err(|error| format!("the server url is not valid: {error}"))?;
    let client = client()?;
    let authorization_server = discover(&client, &url).await?;
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|error| format!("cannot open a local sign-in listener: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("cannot read the local sign-in port: {error}"))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let client_id = register(&client, &authorization_server, &redirect_uri).await?;
    let verifier = random_token(32);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = random_token(24);
    let mut target = Url::parse(&authorization_server.authorization_endpoint)
        .map_err(|error| format!("the authorization endpoint is not a valid url: {error}"))?;
    {
        let mut query = target.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair("client_id", &client_id);
        query.append_pair("redirect_uri", &redirect_uri);
        query.append_pair("state", &state);
        query.append_pair("code_challenge", &challenge);
        query.append_pair("code_challenge_method", "S256");
        query.append_pair("resource", url.as_str());
        if let Some(scopes) = &authorization_server.scopes {
            query.append_pair("scope", scopes);
        }
    }
    let target: String = target.into();
    open(&target);
    let (code, mut stream) = wait_callback(listener, &state, CALLBACK_TIMEOUT).await?;
    let outcome = exchange(
        &client,
        &authorization_server.token_endpoint,
        &code,
        &verifier,
        &redirect_uri,
        &client_id,
        url.as_str(),
        authorization_server.scopes.clone(),
    )
    .await;
    match &outcome {
        Ok(_) => respond_ok(&mut stream).await,
        Err(error) => respond_error(&mut stream, error).await,
    }
    let token = outcome?;
    save_token(store, &spec.id, token.clone())?;
    Ok(OAuthStatus {
        signed_in: true,
        expires_at: token.expires_at,
    })
}

pub(crate) fn random_token(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    rand::rng().fill(buffer.as_mut_slice());
    URL_SAFE_NO_PAD.encode(&buffer)
}

pub(crate) async fn get_json(
    client: &Client,
    url: &str,
) -> Result<Option<serde_json::Value>, String> {
    let response = client
        .get(url)
        .header(ACCEPT, "application/json")
        .send()
        .await
        .map_err(|error| format!("{url} cannot be reached: {}", error.without_url()))?;
    if !response.status().is_success() {
        return Ok(None);
    }
    let text = response
        .text()
        .await
        .map_err(|error| format!("{url} could not be read: {}", error.without_url()))?;
    Ok(serde_json::from_str(&text).ok())
}

async fn discover(client: &Client, server: &Url) -> Result<AuthServer, String> {
    let origin = format!(
        "{}://{}{}",
        server.scheme(),
        server.host_str().ok_or("the server url has no host")?,
        server
            .port()
            .map_or_else(String::new, |port| format!(":{port}"))
    );
    let mut issuers: Vec<String> = Vec::new();
    let resource_candidates = [
        format!(
            "{origin}/.well-known/oauth-protected-resource{}",
            server.path()
        ),
        format!("{origin}/.well-known/oauth-protected-resource"),
    ];
    for candidate in resource_candidates {
        if let Some(metadata) = get_json(client, &candidate).await? {
            if let Some(list) = metadata
                .get("authorization_servers")
                .and_then(serde_json::Value::as_array)
            {
                for issuer in list.iter().filter_map(serde_json::Value::as_str) {
                    if !issuers.iter().any(|known| known == issuer) {
                        issuers.push(issuer.to_owned());
                    }
                }
            }
            break;
        }
    }
    if !issuers.iter().any(|issuer| issuer == &origin) {
        issuers.push(origin);
    }
    for issuer in &issuers {
        let base = issuer.trim_end_matches('/');
        for candidate in [
            format!("{base}/.well-known/oauth-authorization-server"),
            format!("{base}/.well-known/openid-configuration"),
        ] {
            let Some(metadata) = get_json(client, &candidate).await? else {
                continue;
            };
            if let Ok(parsed) = parse_auth_server(&metadata) {
                return Ok(parsed);
            }
        }
    }
    Err(
        "the server does not publish OAuth sign-in settings. Use an API key header instead."
            .to_owned(),
    )
}

pub(crate) fn parse_auth_server(metadata: &serde_json::Value) -> Result<AuthServer, String> {
    let authorization_endpoint = metadata
        .get("authorization_endpoint")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or("the sign-in settings have no authorization endpoint")?
        .to_owned();
    let token_endpoint = metadata
        .get("token_endpoint")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or("the sign-in settings have no token endpoint")?
        .to_owned();
    let registration_endpoint = metadata
        .get("registration_endpoint")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let scopes = metadata
        .get("scopes_supported")
        .and_then(serde_json::Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|value| !value.is_empty());
    Ok(AuthServer {
        authorization_endpoint,
        token_endpoint,
        registration_endpoint,
        scopes,
    })
}

pub(crate) async fn register(
    client: &Client,
    server: &AuthServer,
    redirect_uri: &str,
) -> Result<String, String> {
    let Some(endpoint) = &server.registration_endpoint else {
        return Err(
            "the sign-in server does not accept new applications. Use an API key header instead."
                .to_owned(),
        );
    };
    let body = serde_json::json!({
        "client_name": CLIENT_NAME,
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none"
    });
    let response = client
        .post(endpoint)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|error| {
            format!(
                "the sign-in server cannot be reached: {}",
                error.without_url()
            )
        })?;
    if !response.status().is_success() {
        return Err(format!(
            "the sign-in server refused the application registration ({})",
            response.status().as_u16()
        ));
    }
    let text = response.text().await.map_err(|error| {
        format!(
            "the registration answer is not valid: {}",
            error.without_url()
        )
    })?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| format!("the registration answer is not valid: {error}"))?;
    value
        .get("client_id")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "the sign-in server did not return a client id".to_owned())
}

#[allow(clippy::too_many_arguments)]
async fn exchange(
    client: &Client,
    token_endpoint: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    client_id: &str,
    resource: &str,
    scope: Option<String>,
) -> Result<Token, String> {
    let form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id),
        ("code_verifier", verifier),
        ("resource", resource),
    ];
    let response = client
        .post(token_endpoint)
        .header(ACCEPT, "application/json")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(form_body(&form))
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
            "the token endpoint refused the sign-in ({})",
            response.status().as_u16()
        ));
    }
    let text = response
        .text()
        .await
        .map_err(|error| format!("the token answer is not valid: {}", error.without_url()))?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| format!("the token answer is not valid: {error}"))?;
    token_from(&value, token_endpoint, client_id, resource, scope)
}

fn token_from(
    value: &serde_json::Value,
    token_endpoint: &str,
    client_id: &str,
    resource: &str,
    scope: Option<String>,
) -> Result<Token, String> {
    let access_token = value
        .get("access_token")
        .and_then(serde_json::Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or("the token endpoint did not return an access token")?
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
    let scope = value
        .get("scope")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .map_or(scope, |value| Some(value.to_owned()));
    Ok(Token {
        access_token,
        refresh_token,
        expires_at,
        token_endpoint: token_endpoint.to_owned(),
        client_id: client_id.to_owned(),
        scope,
        resource: Some(resource.to_owned()),
    })
}

async fn refresh_token(client: &Client, token: &Token, refresh: &str) -> Result<Token, String> {
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh),
        ("client_id", token.client_id.as_str()),
    ];
    if let Some(resource) = &token.resource {
        form.push(("resource", resource.as_str()));
    }
    let response = client
        .post(&token.token_endpoint)
        .header(ACCEPT, "application/json")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(form_body(&form))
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
            "the token endpoint refused the renewal ({})",
            response.status().as_u16()
        ));
    }
    let text = response
        .text()
        .await
        .map_err(|error| format!("the renewal answer is not valid: {}", error.without_url()))?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| format!("the renewal answer is not valid: {error}"))?;
    let mut renewed = token_from(
        &value,
        &token.token_endpoint,
        &token.client_id,
        token.resource.as_deref().unwrap_or_default(),
        token.scope.clone(),
    )?;
    if renewed.refresh_token.is_none() {
        renewed.refresh_token = Some(refresh.to_owned());
    }
    Ok(renewed)
}

pub(crate) async fn wait_callback(
    listener: TcpListener,
    expected_state: &str,
    window: Duration,
) -> Result<(String, TcpStream), String> {
    timeout(window, accept_code(listener, expected_state))
        .await
        .map_err(|_| "the sign-in did not finish in time".to_owned())?
}

async fn accept_code(
    listener: TcpListener,
    expected_state: &str,
) -> Result<(String, TcpStream), String> {
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|error| format!("the sign-in listener stopped: {error}"))?;
        let target = read_request_line(&mut stream).await?;
        let Some((path, query)) = target.split_once('?') else {
            respond(&mut stream, 404, "Not found").await;
            continue;
        };
        if path != CALLBACK_PATH {
            respond(&mut stream, 404, "Not found").await;
            continue;
        }
        let params = parse_query(query);
        if params.get("state").map(String::as_str) != Some(expected_state) {
            respond(&mut stream, 400, "The sign-in response did not match.").await;
            return Err("the sign-in response did not match this request".to_owned());
        }
        if let Some(code) = params.get("code") {
            return Ok((code.clone(), stream));
        }
        let detail = params
            .get("error_description")
            .or_else(|| params.get("error"))
            .cloned()
            .unwrap_or_default();
        respond(&mut stream, 400, "Sign-in was refused.").await;
        return Err(format!("sign-in refused: {detail}"));
    }
}

pub(crate) fn form_body(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}",
                urlencoding::encode(key),
                urlencoding::encode(value)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn parse_query(query: &str) -> HashMap<String, String> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let key = urlencoding::decode(key).ok()?.into_owned();
            let value = urlencoding::decode(&value.replace('+', " "))
                .ok()?
                .into_owned();
            Some((key, value))
        })
        .collect()
}

async fn read_request_line(stream: &mut TcpStream) -> Result<String, String> {
    let mut buffer = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    loop {
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|error| format!("the sign-in response could not be read: {error}"))?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") || buffer.len() > 8192 {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buffer);
    let line = text.lines().next().unwrap_or_default();
    let mut parts = line.split_whitespace();
    let _method = parts.next();
    Ok(parts.next().unwrap_or_default().to_owned())
}

async fn respond(stream: &mut TcpStream, status: u16, body: &str) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let page =
        format!("<!doctype html><meta charset=\"utf-8\"><title>Barry Harness</title><p>{body}</p>");
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
}

pub(crate) async fn respond_ok(stream: &mut TcpStream) {
    respond(
        stream,
        200,
        "Sign-in finished. You can close this tab and return to Barry Harness.",
    )
    .await;
}

pub(crate) async fn respond_error(stream: &mut TcpStream, message: &str) {
    let text: String = message
        .chars()
        .map(|character| match character {
            '&' | '<' | '>' => ' ',
            other => other,
        })
        .collect();
    respond(stream, 400, &format!("Sign-in failed: {text}")).await;
}

pub fn apply_bearer(headers: &mut Vec<McpVar>, token: &str) {
    let value = format!("Bearer {token}");
    let mut placed = false;
    headers.retain_mut(|header| {
        if !header.name.eq_ignore_ascii_case(AUTHORIZATION.as_str()) {
            return true;
        }
        if placed {
            return false;
        }
        header.value.clone_from(&value);
        placed = true;
        true
    });
    if !placed {
        headers.push(McpVar {
            name: "Authorization".to_owned(),
            value,
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn spec(port: u16) -> McpServerSpec {
        McpServerSpec {
            id: "remote".to_owned(),
            name: "Remote".to_owned(),
            transport: McpTransport::Http,
            command: String::new(),
            args: Vec::new(),
            env: Vec::new(),
            url: format!("http://127.0.0.1:{port}/mcp"),
            headers: Vec::new(),
            enabled: true,
            timeout_ms: 10_000,
            oauth: true,
        }
    }

    #[test]
    fn auth_server_metadata_requires_both_endpoints() {
        let complete = serde_json::json!({
            "authorization_endpoint": "https://login.example/authorize",
            "token_endpoint": "https://login.example/token",
            "registration_endpoint": "https://login.example/register",
            "scopes_supported": ["openid", "mcp"]
        });
        let parsed = parse_auth_server(&complete).unwrap();
        assert_eq!(
            parsed.authorization_endpoint,
            "https://login.example/authorize"
        );
        assert_eq!(parsed.token_endpoint, "https://login.example/token");
        assert_eq!(
            parsed.registration_endpoint.as_deref(),
            Some("https://login.example/register")
        );
        assert_eq!(parsed.scopes.as_deref(), Some("openid mcp"));
        assert!(parse_auth_server(&serde_json::json!({"authorization_endpoint": "x"})).is_err());
        assert!(parse_auth_server(&serde_json::json!({"token_endpoint": "x"})).is_err());
    }

    #[test]
    fn a_query_string_is_decoded_into_pairs() {
        let params = parse_query("code=abc%2Fdef&state=s+1&empty=");
        assert_eq!(params.get("code").map(String::as_str), Some("abc/def"));
        assert_eq!(params.get("state").map(String::as_str), Some("s 1"));
        assert_eq!(params.get("empty").map(String::as_str), Some(""));
    }

    #[test]
    fn a_token_answer_keeps_its_refresh_token_and_expiry() {
        let value = serde_json::json!({
            "access_token": "a1",
            "refresh_token": "r1",
            "expires_in": 3600,
            "scope": "mcp"
        });
        let token = token_from(
            &value,
            "https://login.example/token",
            "client",
            "https://mcp.example",
            None,
        )
        .unwrap();
        assert_eq!(token.access_token, "a1");
        assert_eq!(token.refresh_token.as_deref(), Some("r1"));
        assert_eq!(token.scope.as_deref(), Some("mcp"));
        assert!(token.expires_at.unwrap() >= now_secs() + 3500);
        assert!(!expired(&token));
        let missing = token_from(
            &serde_json::json!({"token_type": "Bearer"}),
            "t",
            "c",
            "r",
            None,
        );
        assert!(missing.is_err());
    }

    #[test]
    fn expiry_leaves_a_safety_margin() {
        let token = Token {
            access_token: "a".to_owned(),
            refresh_token: None,
            expires_at: Some(now_secs() + 30),
            token_endpoint: "https://login.example/token".to_owned(),
            client_id: "c".to_owned(),
            scope: None,
            resource: None,
        };
        assert!(expired(&token));
        let far = Token {
            expires_at: Some(now_secs() + 3600),
            ..token
        };
        assert!(!expired(&far));
    }

    #[test]
    fn the_store_round_trips_and_ignores_corrupt_files() {
        let root = std::env::temp_dir().join(format!("bh-oauth-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let path = root.join("mcp-oauth.json");
        let token = Token {
            access_token: "a1".to_owned(),
            refresh_token: Some("r1".to_owned()),
            expires_at: Some(now_secs() + 3600),
            token_endpoint: "https://login.example/token".to_owned(),
            client_id: "client".to_owned(),
            scope: None,
            resource: Some("https://mcp.example".to_owned()),
        };
        save_token(&path, "remote", token.clone()).unwrap();
        assert_eq!(load(&path).get("remote"), Some(&token));
        fs::write(&path, "not json").unwrap();
        assert!(load(&path).is_empty());
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn one_authorization_header_replaces_any_previous_one() {
        let mut headers = vec![
            McpVar {
                name: "authorization".to_owned(),
                value: "Bearer stale".to_owned(),
            },
            McpVar {
                name: "X-Other".to_owned(),
                value: "keep".to_owned(),
            },
        ];
        apply_bearer(&mut headers, "fresh");
        assert_eq!(headers.len(), 2);
        assert_eq!(headers[0].value, "Bearer fresh");
        assert_eq!(headers[1].name, "X-Other");
    }

    async fn read_http_request(stream: &mut TcpStream) -> Option<(String, String, String)> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = stream.read(&mut chunk).await.ok()?;
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buffer[..position]).to_string();
                let length = head
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while buffer.len() < position + 4 + length {
                    let read = stream.read(&mut chunk).await.ok()?;
                    if read == 0 {
                        break;
                    }
                    buffer.extend_from_slice(&chunk[..read]);
                }
                let body = String::from_utf8_lossy(&buffer[position + 4..]).to_string();
                let mut parts = head.lines().next()?.split_whitespace();
                let method = parts.next()?.to_owned();
                let target = parts.next()?.to_owned();
                return Some((method, target, body));
            }
        }
        None
    }

    async fn answer(stream: &mut TcpStream, status: u16, body: &str) {
        let response = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
    }

    async fn fake_authorization_server(seen: Arc<Mutex<Vec<String>>>) -> u16 {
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
                    ("GET", "/.well-known/oauth-protected-resource/mcp") => {
                        answer(
                            &mut stream,
                            200,
                            &serde_json::json!({"authorization_servers": [base]}).to_string(),
                        )
                        .await;
                    }
                    ("GET", "/.well-known/oauth-authorization-server") => {
                        answer(
                            &mut stream,
                            200,
                            &serde_json::json!({
                                "authorization_endpoint": format!("{base}/authorize"),
                                "token_endpoint": format!("{base}/token"),
                                "registration_endpoint": format!("{base}/register"),
                                "scopes_supported": ["mcp"]
                            })
                            .to_string(),
                        )
                        .await;
                    }
                    ("POST", "/register") => {
                        seen.lock().unwrap().push(format!("register {body}"));
                        answer(&mut stream, 200, r#"{"client_id":"test-client"}"#).await;
                    }
                    ("POST", "/token") => {
                        seen.lock().unwrap().push(format!("token {body}"));
                        answer(
                            &mut stream,
                            200,
                            r#"{"access_token":"access-1","refresh_token":"refresh-1","expires_in":3600,"token_type":"Bearer"}"#,
                        )
                        .await;
                    }
                    _ => answer(&mut stream, 404, "{}").await,
                }
            }
        });
        port
    }

    #[tokio::test]
    async fn the_browser_flow_registers_exchanges_and_runs_the_callback() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let port = fake_authorization_server(Arc::clone(&seen)).await;
        let root = std::env::temp_dir().join(format!("bh-oauth-flow-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = root.join("mcp-oauth.json");
        let outcome = authorize_with(&spec(port), |target| {
            let target = Url::parse(target).unwrap();
            let query: HashMap<String, String> = target.query_pairs().into_owned().collect();
            assert_eq!(query.get("response_type").map(String::as_str), Some("code"));
            assert_eq!(query.get("code_challenge_method").map(String::as_str), Some("S256"));
            assert_eq!(query.get("client_id").map(String::as_str), Some("test-client"));
            assert_eq!(query.get("scope").map(String::as_str), Some("mcp"));
            assert_eq!(query.get("resource").map(String::as_str), Some(format!("http://127.0.0.1:{port}/mcp").as_str()));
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
        assert!(outcome.signed_in);
        let stored = load(&store).remove("remote").unwrap();
        assert_eq!(stored.access_token, "access-1");
        assert_eq!(stored.refresh_token.as_deref(), Some("refresh-1"));
        assert_eq!(stored.client_id, "test-client");
        let seen = seen.lock().unwrap();
        assert!(seen.iter().any(|entry| entry.starts_with("register")
            && entry.contains("\"client_name\":\"Barry Harness\"")));
        let token_request = seen
            .iter()
            .find(|entry| entry.starts_with("token "))
            .unwrap();
        assert!(token_request.contains("grant_type=authorization_code"));
        assert!(token_request.contains("code=auth-code"));
        assert!(token_request.contains("code_verifier="));
        drop(seen);
        fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn a_mismatched_callback_state_is_refused() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let port = fake_authorization_server(seen).await;
        let root = std::env::temp_dir().join(format!("bh-oauth-state-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = root.join("mcp-oauth.json");
        let error = authorize_with(&spec(port), |target| {
            let target = Url::parse(target).unwrap();
            let redirect = target
                .query_pairs()
                .find(|(key, _)| key == "redirect_uri")
                .map(|(_, value)| value.into_owned())
                .unwrap();
            tokio::spawn(async move {
                let address = redirect
                    .trim_start_matches("http://")
                    .split('/')
                    .next()
                    .unwrap()
                    .to_owned();
                let mut stream = TcpStream::connect(address).await.unwrap();
                let request = "GET /callback?code=auth-code&state=wrong HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
                stream.write_all(request.as_bytes()).await.unwrap();
                let mut answer = String::new();
                let _ = stream.read_to_string(&mut answer).await;
            });
        }, &store)
        .await
        .unwrap_err();
        assert!(error.contains("did not match"), "{error}");
        assert!(load(&store).is_empty());
        fs::remove_dir_all(root).ok();
    }
}
