use crate::{
    agent::{self, Agent, PermissionMode},
    commands::AppState,
    providers,
    turn::FrameSink,
};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use bh_provider::{ProviderRequest, ReasoningConfig, ReasoningDisplay};
use bh_types::{
    ContentBlock, Message, Role, TextBlock,
    ipc::{CloseReason, StreamFrame, ToolDecision},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Session {
    messages: Vec<Message>,
    active: Option<CancellationToken>,
}
struct Server {
    app: AppState,
    sessions: Mutex<HashMap<String, Session>>,
    root: PathBuf,
    auth: String,
}
type Shared = Arc<Server>;
type Failure = (StatusCode, String);
fn invalid(msg: impl Into<String>) -> Failure {
    (StatusCode::BAD_REQUEST, msg.into())
}
fn missing() -> Failure {
    (StatusCode::NOT_FOUND, "Unknown session.".into())
}
impl Server {
    fn sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, Session>> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
pub fn serve() -> ExitCode {
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
        .and_then(|rt| rt.block_on(start()));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(%e,"local server stopped");
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
async fn start() -> Result<(), String> {
    let args = std::env::args().skip(2).collect::<Vec<_>>();
    let port = match args.as_slice() {
        [] => 4890,
        [flag, port] if flag == "--port" => port
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or("Invalid port.")?,
        _ => return Err("Usage: barry serve [--port 4890]".into()),
    };
    let secret = std::env::var("BARRY_API_TOKEN")
        .map_err(|_| "Set BARRY_API_TOKEN before starting the local API.")?;
    if !(32..=256).contains(&secret.len()) || !secret.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(
            "Use a random API token of 32 to 256 printable ASCII characters without spaces.".into(),
        );
    }
    let address = (std::net::Ipv4Addr::LOCALHOST, port);
    let server = Arc::new(Server {
        app: AppState::from_environment(),
        root: std::env::current_dir().map_err(|e| e.to_string())?,
        sessions: Mutex::default(),
        auth: format!("Bearer {secret}"),
    });
    let router = routes(server);
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|e| e.to_string())?;
    axum::serve(listener, router)
        .await
        .map_err(|e| e.to_string())
}
async fn authorize(State(server): State<Shared>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    if headers.contains_key(header::ORIGIN)
        || headers
            .get(header::AUTHORIZATION)
            .map(header::HeaderValue::as_bytes)
            != Some(server.auth.as_bytes())
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    next.run(request).await
}
async fn create(State(s): State<Shared>) -> Result<Json<Value>, Failure> {
    let mut sessions = s.sessions();
    if sessions.len() >= 32 {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            "Delete an idle session first.".into(),
        ));
    }
    let id = format!("{:032x}", rand::random::<u128>());
    sessions.insert(id.clone(), Session::default());
    Ok(Json(json!({"id":id})))
}
async fn history(State(s): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, Failure> {
    let sessions = s.sessions();
    let item = sessions.get(&id).ok_or_else(missing)?;
    Ok(Json(
        json!({"running":item.active.is_some(),"messages":item.messages}),
    ))
}
async fn remove(State(s): State<Shared>, Path(id): Path<String>) -> Result<StatusCode, Failure> {
    let mut sessions = s.sessions();
    if sessions.get(&id).ok_or_else(missing)?.active.is_some() {
        return Err((StatusCode::CONFLICT, "Cancel the turn first.".into()));
    }
    sessions.remove(&id);
    bh_tools::reset_session(&id);
    Ok(StatusCode::NO_CONTENT)
}
async fn cancel(State(s): State<Shared>, Path(id): Path<String>) -> Result<StatusCode, Failure> {
    if let Some(token) = &s.sessions().get(&id).ok_or_else(missing)?.active {
        token.cancel();
    }
    Ok(StatusCode::NO_CONTENT)
}
#[derive(Deserialize)]
struct Decision {
    call_id: String,
    allow: bool,
}
async fn decide(
    State(s): State<Shared>,
    Path(id): Path<String>,
    Json(d): Json<Decision>,
) -> Result<StatusCode, Failure> {
    s.app
        .approvals()
        .decide(
            &id,
            &d.call_id,
            if d.allow {
                ToolDecision::Allow
            } else {
                ToolDecision::Deny
            },
        )
        .map_err(|e| invalid(e.message))?;
    Ok(StatusCode::NO_CONTENT)
}
#[derive(Deserialize)]
struct Prompt {
    prompt: String,
    model: Option<String>,
}
struct Sink(tokio::sync::mpsc::Sender<String>, CancellationToken);
impl FrameSink for Sink {
    fn send(&self, frame: StreamFrame) -> Result<(), String> {
        let mut line = serde_json::to_string(&frame).map_err(|e| e.to_string())?;
        line.push('\n');
        self.0.try_send(line).map_err(|_| {
            self.1.cancel();
            "Stream closed or client too slow.".into()
        })
    }
}
struct Active {
    server: Shared,
    id: String,
}
impl Drop for Active {
    fn drop(&mut self) {
        self.server.app.approvals().forget(&self.id);
        if let Some(item) = self.server.sessions().get_mut(&self.id) {
            item.active = None;
        }
    }
}
async fn send(
    State(s): State<Shared>,
    Path(id): Path<String>,
    Json(input): Json<Prompt>,
) -> Result<Response, Failure> {
    if input.prompt.trim().is_empty() || input.prompt.len() > 32000 {
        return Err(invalid("Provide a prompt up to 32,000 bytes."));
    }
    let cancel = CancellationToken::new();
    let messages = {
        let mut sessions = s.sessions();
        let item = sessions.get_mut(&id).ok_or_else(missing)?;
        if item.active.is_some() {
            return Err((StatusCode::CONFLICT, "Session is busy.".into()));
        }
        if serde_json::to_vec(&item.messages).map_or(true, |v| v.len() > 2_000_000) {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                "Session full. Save the history and create a new session.".into(),
            ));
        }
        item.active = Some(cancel.clone());
        item.messages.clone()
    };
    let active = Active {
        server: s.clone(),
        id: id.clone(),
    };
    let mut settings = s.app.readable_settings().map_err(|e| invalid(e.message))?;
    if let Some(model) = input.model {
        if model.trim().is_empty() || model.len() > 256 || model.chars().any(char::is_control) {
            return Err(invalid("Invalid model."));
        }
        settings.model = model;
    }
    crate::apply_tool_settings(&settings);
    let provider = tokio::time::timeout(
        Duration::from_secs(60),
        providers::resolve(&s.app, &settings, &id),
    )
    .await
    .map_err(|_| invalid("Provider timed out."))?
    .map_err(|e| invalid(e.message))?
    .provider;
    let (request, user, permission) =
        prepare_request(provider.as_ref(), &settings, messages, input.prompt);
    let (tx, rx) = tokio::sync::mpsc::channel(512);
    tokio::spawn(async move {
        let active_turn = active;
        let sink = Sink(tx.clone(), cancel.clone());
        let mut context = crate::run_context::RunContext::root(id.clone());
        context.enforce_catalog = true;
        context.compact_tokens = settings.compact_tokens;
        context.compaction = settings.compaction;
        let agent = Agent {
            session: &id,
            project: Some(&s.root),
            permission,
            shell: bh_tools::Shell::parse(&settings.shell),
            review: None,
            approvals: s.app.approvals(),
            cancel: cancel.clone(),
            correlation: &id,
            store: None,
            tasks: None,
            todos: None,
            extensions: None,
            text_tools: false,
            run: Some(&context),
        };
        let renew: agent::Renew = Box::new(|| Box::pin(async { None }));
        let run = tokio::select! {
            result=agent::run(provider.as_ref(),request,&agent,&sink,&renew)=>Some(result),
            ()=tx.closed()=>None,
            ()=tokio::time::sleep(Duration::from_mins(15))=>None
        };
        cancel.cancel();
        let reason = if let Some(run) = run {
            if let Some(session) = s.sessions().get_mut(&id) {
                session.messages.push(user);
                session.messages.extend(run.messages);
            }
            run.close
        } else {
            CloseReason::Cancelled
        };
        drop(active_turn);
        let _ = sink.send(StreamFrame::Closed { reason });
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|line| (Ok::<_, std::convert::Infallible>(line), rx))
    });
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-ndjson"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}

pub(crate) fn prepare_request(
    provider: &dyn bh_provider::Provider,
    settings: &bh_config::Settings,
    mut messages: Vec<Message>,
    prompt: String,
) -> (ProviderRequest, Message, PermissionMode) {
    let caps = provider.capabilities(&settings.model);
    let user = Message {
        role: Role::User,
        origin: None,
        blocks: vec![ContentBlock::Text(TextBlock { text: prompt })],
    };
    messages.push(user.clone());
    let permission =
        if matches!(settings.permission_mode.as_str(), "deny" | "custom") || !caps.tools {
            PermissionMode::Deny
        } else {
            PermissionMode::Ask
        };
    let tools = bh_tools::builtins()
        .into_iter()
        .filter(|tool| {
            permission != PermissionMode::Deny
                && match tool.name.as_str() {
                    "read_file" | "glob" | "grep" | "list_dir" | "file_info" | "repo_map" => true,
                    "edit_file" | "write_file" | "multi_edit" => !settings.plan_mode,
                    _ => false,
                }
        })
        .collect();
    let request = ProviderRequest {
        model: settings.model.clone(),
        system: crate::commands::system_prompt(settings),
        messages,
        tools,
        max_output_tokens: caps.max_output_tokens,
        reasoning: ReasoningConfig {
            effort: crate::commands::parse_effort(&settings.effort).clamp_to(&caps.efforts),
            display: ReasoningDisplay::Summarized,
        },
        cache: bh_provider::CachePlan::default(),
    };
    (request, user, permission)
}

fn routes(server: Shared) -> Router {
    Router::new()
        .route("/sessions", post(create))
        .route("/sessions/{id}", get(history).delete(remove))
        .route("/sessions/{id}/messages", post(send))
        .route("/sessions/{id}/cancel", post(cancel))
        .route("/sessions/{id}/decisions", post(decide))
        .layer(DefaultBodyLimit::max(65536))
        .layer(middleware::from_fn_with_state(server.clone(), authorize))
        .with_state(server)
}

#[cfg(test)]
mod tests {
    use super::{AppState, Server, routes};
    use reqwest::{Client, StatusCode};
    use std::sync::{Arc, Mutex};
    #[tokio::test]
    async fn loopback_sessions_require_a_token_and_reject_browser_origins() {
        let root = tempfile::tempdir().unwrap();
        let token = format!("{:032x}", rand::random::<u128>());
        let state = Arc::new(Server {
            app: AppState::with_history(Ok(Arc::new(
                bh_store::Store::open(&root.path().join("sessions.db")).unwrap(),
            ))),
            sessions: Mutex::default(),
            root: root.path().to_owned(),
            auth: format!("Bearer {token}"),
        });
        let socket = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let url = format!("http://{}/sessions", socket.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(socket, routes(state)).await.unwrap();
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let unauthorized = client.post(&url).send().await.unwrap();
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
        let browser = client
            .post(&url)
            .bearer_auth(&token)
            .header("Origin", "null")
            .send()
            .await
            .unwrap();
        assert_eq!(browser.status(), StatusCode::UNAUTHORIZED);
        let body = client
            .post(&url)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(&body).unwrap();
        let session = format!("{url}/{}", value["id"].as_str().unwrap());
        let get = || client.get(&session).bearer_auth(&token).send();
        assert_eq!(get().await.unwrap().status(), StatusCode::OK);
        let invalid = client
            .post(format!("{session}/messages"))
            .bearer_auth(&token)
            .header("Content-Type", "application/json")
            .body(r#"{"prompt":"  "}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        let removed = client
            .delete(&session)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(removed.status(), StatusCode::NO_CONTENT);
        assert_eq!(get().await.unwrap().status(), StatusCode::NOT_FOUND);
        server.abort();
    }
}
