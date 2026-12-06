use std::time::Duration;

use bh_claude_cli::{CliError, Login, auth_status, locate, logout, wait_until_signed_in};
use bh_types::{ErrorCode, UserAction, ipc::ErrorEnvelope};
use serde::Serialize;
use tauri::State;
use tokio::sync::Mutex;

use crate::{commands::AppState, providers::CLAUDE_CODE};

const INSTALL_PAGE: &str = "https://code.claude.com/docs/en/setup";
const SIGN_IN_WINDOW: Duration = Duration::from_secs(300);
const CODE_WINDOW: Duration = Duration::from_secs(30);

static LOGIN: Mutex<Option<Login>> = Mutex::const_new(None);

const CLAUDE_ALIASES: [&str; 5] = ["default", "opus", "sonnet", "haiku", "fable"];

pub fn move_old_selection(state: &AppState) {
    let mut settings = state.settings();
    if settings.provider != "anthropic" || !CLAUDE_ALIASES.contains(&settings.model.as_str()) {
        return;
    }
    CLAUDE_CODE.clone_into(&mut settings.provider);
    crate::providers::adopt(&mut settings);
    if let Err(error) = state.replace_settings(settings) {
        tracing::warn!(?error, "the saved Claude model could not be moved");
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeStatus {
    pub installed: bool,
    pub signed_in: bool,
    pub email: Option<String>,
    pub plan: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ClaudeSignIn {
    pub url: String,
}

fn envelope(message: &str, user_action: Option<UserAction>) -> ErrorEnvelope {
    ErrorEnvelope {
        code: ErrorCode::AuthMissing,
        message: message.to_owned(),
        retryable: false,
        user_action,
        request_id: None,
        correlation_id: "claude".to_owned(),
    }
}

fn not_installed() -> ErrorEnvelope {
    envelope(
        "Claude Code is not installed on this computer. Install it first.",
        Some(UserAction::OpenSettings),
    )
}

fn failed(error: &CliError) -> ErrorEnvelope {
    tracing::warn!(%error, "the claude command failed");
    envelope(&format!("Claude Code did not respond: {error}"), None)
}

async fn status_of(program: &std::path::Path) -> Result<ClaudeStatus, ErrorEnvelope> {
    let status = auth_status(program).await.map_err(|error| failed(&error))?;
    Ok(ClaudeStatus {
        installed: true,
        signed_in: status.logged_in,
        email: status.email,
        plan: status.plan,
    })
}

fn signed_out() -> ClaudeStatus {
    ClaudeStatus {
        installed: false,
        signed_in: false,
        email: None,
        plan: None,
    }
}

#[tauri::command]
pub async fn claude_status() -> Result<ClaudeStatus, ErrorEnvelope> {
    match locate() {
        Some(program) => status_of(&program).await,
        None => Ok(signed_out()),
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeWindow {
    pub percent: u8,
    pub resets_at: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeLiveInfo {
    pub model: Option<String>,
    pub five_hour: Option<ClaudeWindow>,
    pub seven_day: Option<ClaudeWindow>,
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn window(source: Option<bh_claude_cli::LimitWindow>) -> Option<ClaudeWindow> {
    source.map(|window| ClaudeWindow {
        percent: (window.utilization * 100.0).round().clamp(0.0, 100.0) as u8,
        resets_at: window.resets_at,
    })
}

#[tauri::command]
pub fn claude_live() -> ClaudeLiveInfo {
    let live = bh_claude_cli::live();
    ClaudeLiveInfo {
        model: live.model,
        five_hour: window(live.five_hour),
        seven_day: window(live.seven_day),
    }
}

#[tauri::command]
pub async fn claude_sign_in() -> Result<ClaudeSignIn, ErrorEnvelope> {
    let program = locate().ok_or_else(not_installed)?;
    let login = Login::start(&program)
        .await
        .map_err(|error| failed(&error))?;
    let url = login.url().to_owned();
    *LOGIN.lock().await = Some(login);
    Ok(ClaudeSignIn { url })
}

#[tauri::command]
pub async fn claude_sign_in_wait(
    state: State<'_, AppState>,
) -> Result<ClaudeStatus, ErrorEnvelope> {
    let program = locate().ok_or_else(not_installed)?;
    let status = wait_until_signed_in(&program, SIGN_IN_WINDOW)
        .await
        .map_err(|error| failed(&error))?;
    if status.logged_in {
        LOGIN.lock().await.take();
        state.catalog().invalidate(CLAUDE_CODE);
    }
    status_of(&program).await
}

#[tauri::command]
pub async fn claude_sign_in_code(
    state: State<'_, AppState>,
    code: String,
) -> Result<ClaudeStatus, ErrorEnvelope> {
    let program = locate().ok_or_else(not_installed)?;
    {
        let mut login = LOGIN.lock().await;
        let Some(login) = login.as_mut() else {
            return Err(envelope(
                "That sign-in attempt is no longer active. Start again.",
                None,
            ));
        };
        login
            .submit_code(&code)
            .await
            .map_err(|error| failed(&error))?;
    }
    let status = wait_until_signed_in(&program, CODE_WINDOW)
        .await
        .map_err(|error| failed(&error))?;
    if !status.logged_in {
        return Err(envelope(
            "Claude Code did not accept that code. Start the sign-in again.",
            None,
        ));
    }
    LOGIN.lock().await.take();
    state.catalog().invalidate(CLAUDE_CODE);
    status_of(&program).await
}

#[tauri::command]
pub async fn claude_sign_out(state: State<'_, AppState>) -> Result<ClaudeStatus, ErrorEnvelope> {
    let program = locate().ok_or_else(not_installed)?;
    logout(&program).await.map_err(|error| failed(&error))?;
    state.catalog().invalidate(CLAUDE_CODE);
    status_of(&program).await
}

#[tauri::command]
pub fn claude_install() -> Result<(), ErrorEnvelope> {
    open::that_detached(INSTALL_PAGE).map_err(|error| {
        tracing::warn!(%error, "the install page could not be opened");
        envelope(
            &format!("Open {INSTALL_PAGE} in your browser to install Claude Code."),
            None,
        )
    })
}
