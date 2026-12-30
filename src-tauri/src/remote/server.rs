#![allow(clippy::needless_pass_by_value)]

use std::{
    net::{SocketAddr, TcpListener},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use axum::{
    Json, Router,
    body::Body,
    extract::{ConnectInfo, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use futures_util::stream;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Manager as _};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use bh_types::ipc::ErrorEnvelope;

use crate::remote::{
    RemoteManager,
    auth::{Auth, SESSION_COOKIE},
    dispatch,
};

const SESSION_CHECK: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct ServerState {
    public_url: Option<String>,
    pub app: AppHandle,
    pub events: broadcast::Sender<String>,
    pub cancel: CancellationToken,
}

pub fn router(state: ServerState) -> Router {
    let open = Router::new()
        .route("/api/remote/session", get(session_info))
        .route("/api/remote/qr.svg", get(login_qr))
        .route("/api/remote/login", post(login))
        .route("/api/remote/pair", post(pair))
        .route("/api/remote/logout", post(logout));
    let guarded = Router::new()
        .route("/api/invoke", post(invoke))
        .route("/api/send_prompt", post(send_prompt))
        .route(
            "/api/dictation",
            post(dictation).layer(axum::extract::DefaultBodyLimit::max(120 * 32_000)),
        )
        .route("/api/events", get(events))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_session,
        ));
    Router::new()
        .merge(open)
        .merge(guarded)
        .fallback(asset)
        .layer(middleware::from_fn(security_headers))
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024))
        .with_state(state)
}

async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn manager(state: &ServerState) -> tauri::State<'_, RemoteManager> {
    state.app.state::<RemoteManager>()
}

fn cookie_token(headers: &HeaderMap) -> Option<String> {
    for value in headers.get_all(header::COOKIE) {
        let Ok(text) = value.to_str() else {
            continue;
        };
        for pair in text.split(';') {
            let mut parts = pair.splitn(2, '=');
            let (Some(name), Some(value)) = (parts.next(), parts.next()) else {
                continue;
            };
            if name.trim() == SESSION_COOKIE && !value.trim().is_empty() {
                return Some(value.trim().to_owned());
            }
        }
    }
    None
}

fn authenticate(state: &ServerState, headers: &HeaderMap) -> bool {
    let Some(token) = cookie_token(headers) else {
        return false;
    };
    let auth: Arc<Auth> = manager(state).auth();
    auth.session_valid(&token)
}

fn session_cookie(token: &str, seconds: u64, remember: bool) -> String {
    let cookie = format!("{SESSION_COOKIE}={token}; Path=/; Secure; HttpOnly; SameSite=Strict");
    if remember {
        format!("{cookie}; Max-Age={seconds}")
    } else {
        cookie
    }
}

fn clear_cookie() -> String {
    format!("{SESSION_COOKIE}=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0")
}

fn error_response(envelope: ErrorEnvelope) -> Response {
    let status = if envelope.code == bh_types::ErrorCode::InvalidRequest {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, Json(json!({ "error": envelope }))).into_response()
}

async fn require_session(
    State(state): State<ServerState>,
    request: Request,
    next: Next,
) -> Response {
    if !authenticate(&state, request.headers()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": { "code": "unauthorized", "message": "Sign in to continue." } })),
        )
            .into_response();
    }
    next.run(request).await
}

async fn session_info(State(state): State<ServerState>, headers: HeaderMap) -> Json<Value> {
    let auth: Arc<Auth> = manager(&state).auth();
    let authenticated = cookie_token(&headers).is_some_and(|token| auth.session_valid(&token));
    Json(json!({
        "authenticated": authenticated,
        "username": auth.username(),
        "passwordSet": auth.password_set(),
    }))
}

async fn login_qr(State(state): State<ServerState>, headers: HeaderMap) -> Response {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|host| {
            !host.is_empty()
                && host.len() <= 255
                && host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '[' | ']'))
        })
        .map(str::to_owned);
    let loopback = host.as_deref().is_some_and(|host| {
        host.parse::<axum::http::uri::Authority>()
            .is_ok_and(|authority| {
                let name = authority.host().trim_matches(['[', ']']);
                name.eq_ignore_ascii_case("localhost")
                    || name
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.to_canonical().is_loopback())
            })
    });
    let base = state
        .public_url
        .clone()
        .or_else(|| {
            if loopback {
                crate::remote::status(&state.app).network_url
            } else {
                None
            }
        })
        .or_else(|| host.map(|host| format!("https://{host}/")));
    let Some(base) = base else {
        return (StatusCode::BAD_REQUEST, "Missing host").into_response();
    };
    let svg = crate::remote::qr_svg(&base);
    if svg.is_empty() {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "QR code could not be created",
        )
            .into_response();
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/svg+xml")
        .body(Body::from(svg))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
    #[serde(default)]
    remember: bool,
}

async fn login(
    State(state): State<ServerState>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    Json(body): Json<LoginBody>,
) -> Response {
    let auth: Arc<Auth> = manager(&state).auth();
    let ip = remote.ip().to_canonical();
    if let Err(retry) = auth.begin_login(ip) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("Retry-After", retry.to_string())],
            Json(json!({ "error": { "code": "rate_limited", "message": format!("Too many attempts. Try again in {retry} seconds.") } })),
        )
            .into_response();
    }
    if !auth.password_set() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": { "code": "no_password", "message": "Remote access is not configured yet." } })),
        )
            .into_response();
    }
    let verified = {
        let auth = Arc::clone(&auth);
        let username = body.username.clone();
        let password = body.password.clone();
        tokio::task::spawn_blocking(move || auth.verify(&username, &password))
            .await
            .unwrap_or(false)
    };
    if !verified {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": { "code": "unauthorized", "message": "Wrong user name or password." } })),
        )
            .into_response();
    }
    auth.clear_login(ip);
    let Some((token, duration)) = auth.create_session(body.remember) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": { "code": "unavailable", "message": "A session could not be created." } })),
        )
            .into_response();
    };
    let mut response = Json(json!({ "ok": true })).into_response();
    if let Ok(value) =
        HeaderValue::from_str(&session_cookie(&token, duration.as_secs(), body.remember))
    {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

#[derive(Deserialize)]
struct PairBody {
    #[serde(default)]
    remember: bool,
    token: String,
}

async fn pair(
    State(state): State<ServerState>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    Json(body): Json<PairBody>,
) -> Response {
    let auth: Arc<Auth> = manager(&state).auth();
    let ip = remote.ip().to_canonical();
    if let Err(retry) = auth.begin_pair(ip) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("Retry-After", retry.to_string())],
            Json(json!({ "error": { "code": "rate_limited", "message": format!("Too many attempts. Try again in {retry} seconds.") } })),
        )
            .into_response();
    }
    if !auth.consume_pairing(body.token.trim()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": { "code": "unauthorized", "message": "This pairing link is invalid or has expired." } })),
        )
            .into_response();
    }
    auth.clear_pair(ip);
    let Some((token, duration)) = auth.create_session(body.remember) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": { "code": "unavailable", "message": "A session could not be created." } })),
        )
            .into_response();
    };
    let mut response = Json(json!({ "ok": true })).into_response();
    if let Ok(value) =
        HeaderValue::from_str(&session_cookie(&token, duration.as_secs(), body.remember))
    {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn logout(State(state): State<ServerState>, headers: HeaderMap) -> Response {
    let auth: Arc<Auth> = manager(&state).auth();
    if let Some(token) = cookie_token(&headers)
        && auth.revoke_session(&token).is_err()
    {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({
            "error": {
                "code": "internal",
                "message": "Could not remove the saved session. Check file permissions and retry."
            }
        }))).into_response();
    }
    let mut response = Json(json!({ "ok": true })).into_response();
    if let Ok(value) = HeaderValue::from_str(&clear_cookie()) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn invoke(State(state): State<ServerState>, Json(body): Json<Value>) -> Response {
    let Some(command) = body.get("command").and_then(Value::as_str) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": { "code": "invalid_request", "message": "Missing command." } })),
        )
            .into_response();
    };
    let args = body.get("args").cloned().unwrap_or(Value::Null);
    match dispatch::invoke(&state.app, command, args).await {
        Ok(value) => Json(json!({ "value": value })).into_response(),
        Err(envelope) => error_response(envelope),
    }
}

#[cfg(windows)]
async fn dictation(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    if headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        != Some("application/octet-stream")
    {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    let Ok(_slot) = SLOTS.try_acquire() else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error":{"message":"Dictation is busy. Please try again."}})),
        )
            .into_response();
    };
    let settings = state
        .app
        .state::<crate::commands::AppState>()
        .settings()
        .dictation;
    let result = bh_tools::dictate_pcm(body.to_vec(), settings).await;
    if !authenticate(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match result {
        Ok(text) if !text.trim().is_empty() => Json(json!({"draft": text.trim(), "message":"Dictation added. Review the draft before sending."})).into_response(),
        result => {
            let message = result.err().map_or_else(|| "No speech was recognized.".to_owned(), |error| error.message);
            (StatusCode::BAD_REQUEST, Json(json!({"error":{"code":"invalid_request","message":message}}))).into_response()
        }
    }
}

#[cfg(not(windows))]
async fn dictation() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({"error":{"message":"Local dictation requires a Windows host."}})),
    )
        .into_response()
}

async fn send_prompt(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let (sender, receiver) = mpsc::channel::<String>(128);
    if let Err(envelope) = dispatch::stream_prompt(&state.app, body, sender) {
        return error_response(envelope);
    }
    let body = Body::from_stream(stream::unfold(
        (receiver, state, headers),
        |(mut receiver, state, headers)| async move {
            loop {
                let line = tokio::select! {
                    biased;
                    () = state.cancel.cancelled() => return None,
                    line = receiver.recv() => Some(line?),
                    () = tokio::time::sleep(SESSION_CHECK) => None,
                };
                if !authenticate(&state, &headers) {
                    return None;
                }
                if let Some(line) = line {
                    return Some((Ok::<_, std::io::Error>(line), (receiver, state, headers)));
                }
            }
        },
    ));
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[derive(Deserialize)]
struct EventsQuery {
    events: Option<String>,
}

async fn events(
    State(state): State<ServerState>,
    Query(query): Query<EventsQuery>,
    headers: HeaderMap,
) -> Sse<impl futures_util::Stream<Item = Result<Event, std::convert::Infallible>>> {
    let wanted: Option<Vec<String>> = query.events.map(|list| {
        list.split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .collect()
    });
    let mut source = state.events.subscribe();
    let (sender, receiver) = mpsc::channel::<Result<Event, std::convert::Infallible>>(64);
    tokio::spawn(async move {
        let mut check = tokio::time::interval(SESSION_CHECK);
        loop {
            let message = tokio::select! {
                biased;
                () = state.cancel.cancelled() => break,
                () = sender.closed() => break,
                _ = check.tick() => {
                    if authenticate(&state, &headers) {
                        continue;
                    }
                    break;
                }
                message = source.recv() => message,
            };
            if !authenticate(&state, &headers) {
                break;
            }
            match message {
                Ok(message) => {
                    let parsed: Value = serde_json::from_str(&message).unwrap_or(Value::Null);
                    let name = parsed
                        .get("event")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    if let Some(list) = &wanted
                        && !list.contains(&name)
                    {
                        continue;
                    }
                    let data =
                        json!({ "payload": parsed.get("payload").cloned().unwrap_or(Value::Null) });
                    let event = Event::default().event(name).data(data.to_string());
                    if sender.send(Ok(event)).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if sender
                        .send(Ok(Event::default().event("resync").data("{}")))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    let stream = stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|item| (item, receiver))
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(20)))
}

async fn asset(State(state): State<ServerState>, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let candidate = if path.is_empty() { "index.html" } else { path };
    let resolver = state.app.asset_resolver();
    if let Some(file) = resolver.get(candidate.to_owned()) {
        let mime = if file.mime_type.is_empty() {
            mime_for(candidate).to_owned()
        } else {
            file.mime_type
        };
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .body(Body::from(file.bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }
    if let Some(file) = disk_asset(candidate) {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime_for(candidate))
            .body(Body::from(file))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }
    if !candidate.contains('.') {
        if let Some(file) = resolver.get("index.html".to_owned()) {
            return Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .body(Body::from(file.bytes))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
        }
        if let Some(file) = disk_asset("index.html") {
            return Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .body(Body::from(file))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
        }
    }
    (StatusCode::NOT_FOUND, "Not found").into_response()
}

fn asset_path(root: &Path, path: &str) -> Option<PathBuf> {
    let relative = Path::new(path);
    let safe = !path.contains([':', '\\'])
        && relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
    safe.then(|| root.join(relative))
}

fn disk_asset(path: &str) -> Option<Vec<u8>> {
    let root = std::env::current_dir().ok()?.join("dist");
    let file = asset_path(&root, path)?;
    if !file.is_file() {
        return None;
    }
    std::fs::read(file).ok()
}

fn mime_for(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Identity {
    names: Vec<String>,
    #[serde(default)]
    pub(super) root: Vec<u8>,
    #[serde(default)]
    expires: i64,
    certificate: Vec<u8>,
    key: Vec<u8>,
}

impl Identity {
    pub(super) fn load(hosts: &[std::net::IpAddr], domain: Option<&str>) -> std::io::Result<Self> {
        let file = bh_config::settings_path().with_file_name("remote-https.json");
        Self::load_at(&file, hosts, domain)
    }

    fn load_at(
        file: &Path,
        hosts: &[std::net::IpAddr],
        domain: Option<&str>,
    ) -> std::io::Result<Self> {
        let mut names = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
        names.extend(hosts.iter().map(ToString::to_string));
        names.extend(domain.map(str::to_owned));
        match std::fs::read(file) {
            Ok(bytes) => {
                let identity: Self = serde_json::from_slice(&bytes)?;
                if identity.names == names
                    && !identity.root.is_empty()
                    && identity.expires > time::OffsetDateTime::now_utc().unix_timestamp() + 86400
                {
                    return Ok(identity);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let identity = Self::issue(names).map_err(std::io::Error::other)?;
        let folder = file
            .parent()
            .ok_or_else(|| std::io::Error::other("Missing settings folder"))?;
        std::fs::create_dir_all(folder)?;
        let mut staged = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer(&mut staged, &identity)?;
        staged.persist(file)?;
        Ok(identity)
    }

    fn issue(names: Vec<String>) -> Result<Self, rcgen::Error> {
        use rcgen::{
            BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer,
            KeyPair, KeyUsagePurpose,
        };
        let now = time::OffsetDateTime::now_utc();
        let mut ca = CertificateParams::new(Vec::<String>::new())?;
        ca.distinguished_name.push(
            DnType::CommonName,
            format!("Barry Harness Remote {:016X}", rand::random::<u64>()),
        );
        ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        ca.not_before = now - time::Duration::days(1);
        ca.not_after = now + time::Duration::days(366);
        let signer = KeyPair::generate()?;
        let root = ca.self_signed(&signer)?;
        let mut leaf = CertificateParams::new(names.clone())?;
        leaf.distinguished_name
            .push(DnType::CommonName, "Barry Harness Remote");
        leaf.not_before = ca.not_before;
        leaf.not_after = now + time::Duration::days(365);
        leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        leaf.use_authority_key_identifier_extension = true;
        let key = KeyPair::generate()?;
        let certificate = leaf.signed_by(&key, &Issuer::new(ca, signer))?;
        Ok(Self {
            names,
            expires: leaf.not_after.unix_timestamp(),
            root: root.der().to_vec(),
            certificate: certificate.der().to_vec(),
            key: key.serialize_der(),
        })
    }

    pub(super) fn into_config(self) -> std::io::Result<axum_server::tls_rustls::RustlsConfig> {
        use rustls::client::danger::ServerCertVerifier as _;
        let mut roots = rustls::RootCertStore::empty();
        roots.add(self.root.into()).map_err(std::io::Error::other)?;
        let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::new(crypto_provider()),
        )
        .build()
        .map_err(std::io::Error::other)?;
        let leaf = rustls::pki_types::CertificateDer::from(self.certificate);
        for name in &self.names {
            let host = rustls::pki_types::ServerName::try_from(name.as_str())
                .map_err(std::io::Error::other)?;
            verifier
                .verify_server_cert(&leaf, &[], &host, &[], rustls::pki_types::UnixTime::now())
                .map_err(std::io::Error::other)?;
        }
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(crypto_provider()))
            .with_safe_default_protocol_versions()
            .map_err(std::io::Error::other)?
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf],
                rustls::pki_types::PrivatePkcs8KeyDer::from(self.key).into(),
            )
            .map_err(std::io::Error::other)?;
        Ok(axum_server::tls_rustls::RustlsConfig::from_config(
            Arc::new(config),
        ))
    }

    pub(super) fn fingerprint(&self) -> String {
        Self::digest(&self.certificate)
    }

    pub(super) fn digest(bytes: &[u8]) -> String {
        ring::digest::digest(&ring::digest::SHA256, bytes)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }
}

#[allow(deprecated)]
fn crypto_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

pub(super) fn spawn_server(
    app: AppHandle,
    listener: TcpListener,
    public_url: Option<String>,
    events: broadcast::Sender<String>,
    cancel: CancellationToken,
    config: axum_server::tls_rustls::RustlsConfig,
) {
    let state = ServerState {
        public_url,
        app: app.clone(),
        events,
        cancel: cancel.clone(),
    };
    tauri::async_runtime::spawn(async move {
        let outcome = async {
            let handle = axum_server::Handle::new();
            let server = axum_server::from_tcp_rustls(listener, config)?.handle(handle.clone());
            let service = router(state).into_make_service_with_connect_info::<SocketAddr>();
            let serving = server.serve(service);
            tokio::pin!(serving);
            tokio::select! {
                result = &mut serving => result,
                () = cancel.cancelled() => {
                    handle.graceful_shutdown(Some(Duration::from_secs(3)));
                    serving.await
                }
            }
        }
        .await;
        let manager = app.state::<RemoteManager>();
        let mut running = manager
            .server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !cancel.is_cancelled() {
            *running = None;
            manager.set_error(Some(outcome.err().map_or_else(
                || "Remote access stopped unexpectedly.".to_owned(),
                |error| format!("HTTPS server stopped: {error}"),
            )));
        }
    });
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::asset_path;

    #[test]
    fn https_identity_survives_restart_and_cookies_require_tls() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("identity.json");
        let first = super::Identity::load_at(&file, &[], None).unwrap();
        let second = super::Identity::load_at(&file, &[], None).unwrap();
        assert_eq!(first.fingerprint(), second.fingerprint());
        assert_eq!(first.root, second.root);
        assert_ne!(first.root, first.certificate);
        let mut expired = second;
        expired.expires = 0;
        std::fs::write(&file, serde_json::to_vec(&expired).unwrap()).unwrap();
        let replacement = super::Identity::load_at(&file, &[], None).unwrap();
        assert_ne!(first.root, replacement.root);
        first.into_config().unwrap();
        assert!(super::session_cookie("token", 60, false).contains("Secure"));
        assert!(!super::session_cookie("token", 60, false).contains("Max-Age"));
        assert!(super::session_cookie("token", 60, true).contains("Max-Age=60"));
    }

    #[cfg(windows)]
    #[test]
    fn trust_changes_only_the_selected_root_in_an_isolated_windows_store() {
        use super::super::certificate_trust;
        let mut store = schannel::cert_store::Memory::new().unwrap().into_store();
        let mut first = super::Identity::issue(vec!["localhost".into()]).unwrap();
        let second = super::Identity::issue(vec!["localhost".into()]).unwrap();
        assert!(!certificate_trust(&mut store, &first.root, None).unwrap());
        for root in [&first.root, &second.root, &first.root] {
            assert!(certificate_trust(&mut store, root, Some(true)).unwrap());
        }
        assert_eq!(store.certs().count(), 2);
        assert!(!certificate_trust(&mut store, &first.root, Some(false)).unwrap());
        assert!(certificate_trust(&mut store, &second.root, None).unwrap());
        first.root = second.root;
        assert!(first.into_config().is_err());
    }

    #[tokio::test]
    async fn a_trusted_client_can_connect_to_the_https_listener() {
        let folder = tempfile::tempdir().unwrap();
        let identity = super::Identity::load_at(
            &folder.path().join("server.json"),
            &["2001:db8::12".parse().unwrap()],
            Some("barry.example.org"),
        )
        .unwrap();
        let certificate = reqwest::Certificate::from_der(&identity.root).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let server =
            axum_server::from_tcp_rustls(listener, identity.into_config().unwrap()).unwrap();
        let router = axum::Router::new().route("/", axum::routing::get(|| async { "connected" }));
        let task = tokio::spawn(
            server.serve(router.into_make_service_with_connect_info::<std::net::SocketAddr>()),
        );
        let client = reqwest::Client::builder()
            .no_proxy()
            .resolve("barry.example.org", address)
            .add_root_certificate(certificate)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let response = client
            .get(format!("https://{address}/"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.text().await.unwrap(), "connected");
        let by_name = client
            .get(format!("https://barry.example.org:{}/", address.port()))
            .send()
            .await
            .unwrap();
        assert_eq!(by_name.text().await.unwrap(), "connected");
        task.abort();
    }

    #[test]
    fn only_files_inside_the_app_folder_can_be_requested() {
        let root = Path::new("dist");
        assert_eq!(
            asset_path(root, "assets/app.js"),
            Some(root.join("assets/app.js"))
        );
        for outside in [
            "C:/Windows/win.ini",
            "C:win.ini",
            "../settings.json",
            "a/../../b",
            "/etc/passwd",
            "\\\\server\\share\\x",
            "app.js:stream",
        ] {
            assert_eq!(asset_path(root, outside), None, "{outside}");
        }
    }
}
