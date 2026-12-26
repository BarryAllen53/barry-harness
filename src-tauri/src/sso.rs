use bh_types::ErrorCode;
use bh_types::ipc::ErrorEnvelope;
use tauri::State;

use crate::commands::AppState;

fn failure(message: String) -> ErrorEnvelope {
    ErrorEnvelope {
        code: ErrorCode::AuthMissing,
        message,
        retryable: false,
        user_action: None,
        request_id: None,
        correlation_id: "sso".to_owned(),
    }
}

pub async fn access_token(issuer: &str) -> Result<String, ErrorEnvelope> {
    if issuer.trim().is_empty() {
        return Err(failure(
            "Single sign-on is required, but no identity provider URL is set. Add it in Settings, then sign in."
                .to_owned(),
        ));
    }
    bh_ext::oidc::access_token(issuer).await.map_err(failure)
}

#[tauri::command(async)]
pub fn sso_status() -> bh_ext::oidc::Status {
    bh_ext::oidc::status()
}

#[tauri::command]
pub async fn sso_sign_in(
    state: State<'_, AppState>,
) -> Result<bh_ext::oidc::Status, ErrorEnvelope> {
    let settings = state.settings();
    let enterprise = &settings.enterprise;
    let issuer = enterprise.sso_issuer.clone();
    let client_id = enterprise.sso_client_id.clone();
    let scopes = enterprise.sso_scopes.clone();
    let status = bh_ext::oidc::sign_in(&issuer, &client_id, &scopes, |url| {
        if let Err(error) = open::that_detached(url) {
            tracing::warn!(%error, "the sign-in page could not be opened");
        }
    })
    .await
    .map_err(failure)?;
    crate::audit::record(
        "sso_sign_in",
        serde_json::json!({ "issuer": status.issuer }),
    );
    Ok(status)
}

#[tauri::command(async)]
pub fn sso_sign_out() -> Result<bh_ext::oidc::Status, ErrorEnvelope> {
    bh_ext::oidc::sign_out().map_err(failure)?;
    crate::audit::record("sso_sign_out", serde_json::json!({}));
    Ok(bh_ext::oidc::status())
}
