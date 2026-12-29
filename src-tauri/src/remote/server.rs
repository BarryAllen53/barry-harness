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
use serde::Deserialize;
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

fn session_cookie(token: &str, seconds: u64) -> String {
    format!("{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={seconds}")
}

fn clear_cookie() -> String {
    format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0")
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
        let name = host.split(':').next().unwrap_or(host);
        name.eq_ignore_ascii_case("localhost") || name == "[::1]" || name.starts_with("127.")
    });
    let base = if loopback {
        crate::remote::status(&state.app).network_url
    } else {
        None
    }
    .or_else(|| host.map(|host| format!("http://{host}/")));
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
    let ip = remote.ip();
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
    if let Ok(value) = HeaderValue::from_str(&session_cookie(&token, duration.as_secs())) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

#[derive(Deserialize)]
struct PairBody {
    token: String,
}

async fn pair(
    State(state): State<ServerState>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    Json(body): Json<PairBody>,
) -> Response {
    let auth: Arc<Auth> = manager(&state).auth();
    let ip = remote.ip();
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
    let Some((token, duration)) = auth.create_session(true) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": { "code": "unavailable", "message": "A session could not be created." } })),
        )
            .into_response();
    };
    let mut response = Json(json!({ "ok": true })).into_response();
    if let Ok(value) = HeaderValue::from_str(&session_cookie(&token, duration.as_secs())) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn logout(State(state): State<ServerState>, headers: HeaderMap) -> Response {
    let auth: Arc<Auth> = manager(&state).auth();
    if let Some(token) = cookie_token(&headers) {
        auth.revoke_session(&token);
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

async fn send_prompt(State(state): State<ServerState>, Json(body): Json<Value>) -> Response {
    let (sender, receiver) = mpsc::unbounded_channel::<String>();
    if let Err(envelope) = dispatch::stream_prompt(&state.app, body, sender) {
        return error_response(envelope);
    }
    let cancel = state.cancel.clone();
    let body = Body::from_stream(stream::unfold(
        (receiver, cancel),
        |(mut receiver, cancel)| async move {
            let line = tokio::select! {
                biased;
                () = cancel.cancelled() => return None,
                line = receiver.recv() => line?,
            };
            Some((Ok::<_, std::io::Error>(line), (receiver, cancel)))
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
                Err(broadcast::error::RecvError::Lagged(_)) => {}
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

pub fn spawn_server(
    app: AppHandle,
    listener: TcpListener,
    events: broadcast::Sender<String>,
    cancel: CancellationToken,
) {
    let state = ServerState {
        app,
        events,
        cancel: cancel.clone(),
    };
    let router = router(state);
    tauri::async_runtime::spawn(async move {
        let listener = match tokio::net::TcpListener::from_std(listener) {
            Ok(listener) => listener,
            Err(error) => {
                tracing::warn!(%error, "the remote server could not listen");
                return;
            }
        };
        let service = router.into_make_service_with_connect_info::<SocketAddr>();
        let _ = axum::serve(listener, service)
            .with_graceful_shutdown(async move { cancel.cancelled().await })
            .await;
    });
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::asset_path;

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
