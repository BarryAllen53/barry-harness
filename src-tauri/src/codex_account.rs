use std::time::Duration;

use bh_codex_cli::{CodexError, DeviceLogin, locate, logout, status};
use bh_types::{ErrorCode, UserAction, ipc::ErrorEnvelope};
use serde::Serialize;
use tauri::State;
use tokio::sync::Mutex;

use crate::{commands::AppState, providers::CODEX};

const INSTALL_PAGE: &str = "https://github.com/openai/codex";
const SIGN_IN_WINDOW: Duration = Duration::from_mins(15);

static LOGIN: Mutex<Option<DeviceLogin>> = Mutex::const_new(None);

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
    let login = DeviceLogin::start(&program)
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
    state.catalog().invalidate(CODEX);
    status_of(&program).await
}

#[tauri::command]
pub async fn codex_sign_out(state: State<'_, AppState>) -> Result<CodexStatus, ErrorEnvelope> {
    let program = locate().ok_or_else(not_installed)?;
    logout(&program).await.map_err(|error| failed(&error))?;
    state.catalog().invalidate(CODEX);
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
