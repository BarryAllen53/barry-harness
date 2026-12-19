use std::time::{Duration, Instant};

use bh_codex_cli::{ChatGptLogin, CodexError, locate, logout, status};
use bh_types::{ErrorCode, UserAction, ipc::ErrorEnvelope};
use serde::Serialize;
use tauri::State;
use tokio::sync::Mutex;

use crate::{
    claude_account::{ProviderLive, UsageWindow},
    commands::AppState,
    providers::CODEX,
};

static LIMITS: Mutex<Option<(Instant, Result<ProviderLive, ErrorEnvelope>)>> =
    Mutex::const_new(None);
static SWITCH: Mutex<Option<tokio::sync::oneshot::Sender<()>>> = Mutex::const_new(None);

#[tauri::command]
pub async fn codex_cancel_switch() {
    if let Some(cancel) = SWITCH.lock().await.take() {
        let _ = cancel.send(());
    }
}

async fn invalidate_account(state: &AppState) {
    state.catalog().invalidate(CODEX);
    *LIMITS.lock().await = None;
}

async fn read_limits() -> Result<ProviderLive, ErrorEnvelope> {
    let program = locate().ok_or_else(not_installed)?;
    let limits = bh_codex_cli::rate_limits(&program)
        .await
        .map_err(|error| failed(&error))?;
    let convert = |value: bh_codex_cli::UsageWindow| UsageWindow {
        percent: value.percent,
        resets_at: value.resets_at,
    };
    Ok(ProviderLive {
        model: None,
        five_hour: limits.five_hour.map(convert),
        seven_day: limits.seven_day.map(convert),
    })
}

#[tauri::command]
pub async fn codex_live() -> Result<ProviderLive, ErrorEnvelope> {
    let mut cache = LIMITS.lock().await;
    if let Some((when, result)) = cache.as_ref()
        && when.elapsed() < Duration::from_secs(15)
    {
        return result.clone();
    }
    let result = tokio::time::timeout(Duration::from_secs(12), read_limits())
        .await
        .unwrap_or_else(|_| Err(failed(&CodexError::TimedOut)));
    *cache = Some((Instant::now(), result.clone()));
    result
}

#[tauri::command]
pub async fn codex_switch_workspace(
    state: State<'_, AppState>,
) -> Result<CodexStatus, ErrorEnvelope> {
    let (cancel, mut canceled) = tokio::sync::oneshot::channel();
    {
        let mut pending = SWITCH.lock().await;
        if pending.as_ref().is_some_and(|sender| !sender.is_closed()) {
            return Err(envelope("A workspace switch is already in progress.", None));
        }
        *pending = Some(cancel);
    }
    let program = locate().ok_or_else(not_installed)?;
    let mut login = ChatGptLogin::start(&program, true)
        .await
        .map_err(|error| failed(&error))?;
    if canceled.try_recv().is_ok() {
        login.cancel().await;
        return Err(envelope("Workspace switch canceled.", None));
    }
    if !login.url().starts_with("https://auth.openai.com/")
        || open::that_detached(login.url()).is_err()
    {
        login.cancel().await;
        return Err(envelope(
            "Could not open the ChatGPT workspace sign-in page.",
            None,
        ));
    }
    let outcome = tokio::select! {
        result = login.wait(SIGN_IN_WINDOW) => result.map_err(|error| failed(&error)),
        _ = canceled => Err(envelope("Workspace switch canceled.", None)),
    };
    if let Err(error) = outcome {
        login.cancel().await;
        return Err(error);
    }
    drop(login);
    invalidate_account(&state).await;
    status_of(&program).await
}

const INSTALL_PAGE: &str = "https://github.com/openai/codex";
const SIGN_IN_WINDOW: Duration = Duration::from_mins(15);

static LOGIN: Mutex<Option<ChatGptLogin>> = Mutex::const_new(None);

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexStatus {
    pub installed: bool,
    pub signed_in: bool,
    pub email: Option<String>,
    pub plan: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CodexSignIn {
    pub url: String,
    pub code: String,
}

fn envelope(message: &str, user_action: Option<UserAction>) -> ErrorEnvelope {
    ErrorEnvelope {
        code: ErrorCode::AuthMissing,
        message: message.to_owned(),
        retryable: false,
        user_action,
        request_id: None,
        correlation_id: "codex".to_owned(),
    }
}

fn not_installed() -> ErrorEnvelope {
    envelope(
        "Codex is not installed on this computer. Install it first.",
        Some(UserAction::OpenSettings),
    )
}

fn failed(error: &CodexError) -> ErrorEnvelope {
    tracing::warn!(%error, "the codex command failed");
    envelope(&format!("Codex did not respond: {error}"), None)
}

async fn status_of(program: &std::path::Path) -> Result<CodexStatus, ErrorEnvelope> {
    let found = status(program).await.map_err(|error| failed(&error))?;
    Ok(CodexStatus {
        installed: true,
        signed_in: found.signed_in,
        email: found.email,
        plan: found.plan,
    })
}

#[tauri::command]
pub async fn codex_status() -> Result<CodexStatus, ErrorEnvelope> {
    match locate() {
        Some(program) => status_of(&program).await,
        None => Ok(CodexStatus {
            installed: false,
            signed_in: false,
            email: None,
            plan: None,
        }),
    }
}

#[tauri::command]
pub async fn codex_sign_in() -> Result<CodexSignIn, ErrorEnvelope> {
    let program = locate().ok_or_else(not_installed)?;
    let login = ChatGptLogin::start(&program, false)
        .await
        .map_err(|error| failed(&error))?;
    let sign_in = CodexSignIn {
        url: login.url().to_owned(),
        code: login.code().to_owned(),
    };
    *LOGIN.lock().await = Some(login);
    Ok(sign_in)
}

#[tauri::command]
pub async fn codex_sign_in_wait(state: State<'_, AppState>) -> Result<CodexStatus, ErrorEnvelope> {
    let program = locate().ok_or_else(not_installed)?;
    let mut login = LOGIN.lock().await.take().ok_or_else(|| {
        envelope(
            "That sign-in attempt is no longer active. Start again.",
            None,
        )
    })?;
    let outcome = login.wait(SIGN_IN_WINDOW).await;
    if outcome.is_err() {
        login.cancel().await;
    }
    drop(login);
    outcome.map_err(|error| failed(&error))?;
    invalidate_account(&state).await;
    status_of(&program).await
}

#[tauri::command]
pub async fn codex_sign_out(state: State<'_, AppState>) -> Result<CodexStatus, ErrorEnvelope> {
    let program = locate().ok_or_else(not_installed)?;
    logout(&program).await.map_err(|error| failed(&error))?;
    invalidate_account(&state).await;
    status_of(&program).await
}

#[tauri::command]
pub fn codex_install() -> Result<(), ErrorEnvelope> {
    open::that_detached(INSTALL_PAGE).map_err(|error| {
        tracing::warn!(%error, "the install page could not be opened");
        envelope(
            &format!("Open {INSTALL_PAGE} in your browser to install Codex."),
            None,
        )
    })
}
