mod provider;
mod server;

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use serde_json::{Value, json};

pub use provider::CodexCliProvider;
pub use server::{AppServer, Incoming};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub const DISABLED_FEATURES: [&str; 16] = [
    "apps",
    "goals",
    "multi_agent",
    "image_generation",
    "shell_tool",
    "hooks",
    "browser_use",
    "browser_use_external",
    "computer_use",
    "unified_exec",
    "view_image",
    "plugins",
    "tool_suggest",
    "sleep_tool",
    "in_app_browser",
    "remote_plugin",
];

#[derive(Debug, thiserror::Error)]
pub enum CodexError {
    #[error("the codex command was not found; install Codex and run codex login")]
    NotInstalled,
    #[error("the codex command could not be started: {0}")]
    Spawn(std::io::Error),
    #[error("the codex command could not be written to: {0}")]
    Write(std::io::Error),
    #[error("the codex command closed before it answered")]
    Closed,
    #[error("the codex command did not answer in time")]
    TimedOut,
    #[error("the codex command answered with something unexpected: {0}")]
    Protocol(String),
    #[error("the codex command refused the request: {0}")]
    Rejected(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexModel {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub efforts: Vec<String>,
    pub default_effort: String,
    pub is_default: bool,
    pub vision: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountStatus {
    pub signed_in: bool,
    pub method: Option<String>,
    pub email: Option<String>,
    pub plan: Option<String>,
}

pub fn locate() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["codex.exe", "codex.cmd"]
    } else {
        &["codex"]
    };
    let mut directories: Vec<PathBuf> = std::env::var_os("PATH")
        .map_or_else(Vec::new, |path| std::env::split_paths(&path).collect());
    if cfg!(windows)
        && let Some(roaming) = std::env::var_os("APPDATA")
    {
        directories.push(PathBuf::from(roaming).join("npm"));
    }
    directories
        .iter()
        .flat_map(|directory| names.iter().map(move |name| directory.join(name)))
        .find(|candidate| candidate.is_file())
}

pub(crate) fn parse_status(response: &Value) -> AccountStatus {
    let account = response.get("account").filter(|account| !account.is_null());
    let text = |key: &str| {
        account
            .and_then(|account| account.get(key))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    AccountStatus {
        signed_in: account.is_some(),
        method: text("type"),
        email: text("email"),
        plan: text("planType"),
    }
}

pub(crate) fn parse_models(response: &Value) -> Vec<CodexModel> {
    let text = |model: &Value, key: &str| {
        model
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    response
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|model| {
            model
                .get("model")
                .and_then(Value::as_str)
                .is_some_and(|id| !id.trim().is_empty() && id != "codex-auto-review")
        })
        .map(|model| CodexModel {
            id: text(model, "model"),
            display_name: {
                let name = text(model, "displayName");
                let name = if name.is_empty() {
                    text(model, "model")
                } else {
                    name
                };
                if model["hidden"] == true {
                    format!("{name} (hidden)")
                } else {
                    name
                }
            },
            description: text(model, "description"),
            efforts: model
                .get("supportedReasoningEfforts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    option
                        .get("reasoningEffort")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .collect(),
            default_effort: text(model, "defaultReasoningEffort"),
            is_default: model
                .get("isDefault")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            vision: model
                .get("inputModalities")
                .and_then(Value::as_array)
                .is_some_and(|modalities| modalities.iter().any(|item| item == "image")),
        })
        .collect()
}

pub async fn status(program: &Path) -> Result<AccountStatus, CodexError> {
    let (server, _events) = AppServer::connect(program).await?;
    let response = server
        .request(
            "account/read",
            json!({ "refreshToken": false }),
            REQUEST_TIMEOUT,
        )
        .await?;
    Ok(parse_status(&response))
}

pub async fn models(program: &Path) -> Result<Vec<CodexModel>, CodexError> {
    let (server, _events) = AppServer::connect(program).await?;
    let mut found = Vec::new();
    let mut cursor = Value::Null;
    for _ in 0..10 {
        let response = server
            .request(
                "model/list",
                json!({ "includeHidden": true, "limit": 100, "cursor": cursor }),
                REQUEST_TIMEOUT,
            )
            .await?;
        found.extend(parse_models(&response));
        cursor = response.get("nextCursor").cloned().unwrap_or(Value::Null);
        if cursor.is_null() {
            break;
        }
    }
    found.sort_by_key(|model| !model.is_default);
    Ok(found)
}

pub async fn logout(program: &Path) -> Result<(), CodexError> {
    let (server, _events) = AppServer::connect(program).await?;
    server
        .request("account/logout", json!({}), REQUEST_TIMEOUT)
        .await
        .map(|_| ())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageWindow {
    pub percent: u8,
    pub resets_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RateLimits {
    pub five_hour: Option<UsageWindow>,
    pub seven_day: Option<UsageWindow>,
}

fn parse_limits(response: &Value) -> RateLimits {
    let limits = response
        .pointer("/rateLimitsByLimitId/codex")
        .filter(|v| v.is_object())
        .unwrap_or(&response["rateLimits"]);
    let mut result = RateLimits::default();
    for window in [&limits["primary"], &limits["secondary"]] {
        let (Some(percent @ 0..=100), Some(resets_at @ 1..)) =
            (window["usedPercent"].as_u64(), window["resetsAt"].as_i64())
        else {
            continue;
        };
        let usage = UsageWindow {
            percent: u8::try_from(percent).expect("percentage is bounded"),
            resets_at,
        };
        match window["windowDurationMins"].as_u64() {
            Some(300) => result.five_hour = Some(usage),
            Some(10_080) => result.seven_day = Some(usage),
            _ => {}
        }
    }
    result
}

pub async fn rate_limits(program: &Path) -> Result<RateLimits, CodexError> {
    let (server, _events) = AppServer::connect(program).await?;
    let response = server
        .request("account/rateLimits/read", Value::Null, REQUEST_TIMEOUT)
        .await?;
    Ok(parse_limits(&response))
}

pub struct ChatGptLogin {
    server: std::sync::Arc<AppServer>,
    events: tokio::sync::mpsc::Receiver<Incoming>,
    login_id: String,
    url: String,
    code: String,
}

impl ChatGptLogin {
    pub async fn start(program: &Path, browser: bool) -> Result<Self, CodexError> {
        let (server, events) = AppServer::connect(program).await?;
        let response = server
            .request(
                "account/login/start",
                if browser {
                    json!({"type":"chatgpt","codexStreamlinedLogin":false})
                } else {
                    json!({ "type": "chatgptDeviceCode" })
                },
                REQUEST_TIMEOUT,
            )
            .await?;
        let field = |key: &str| {
            response
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| CodexError::Protocol(format!("the login answer has no {key}")))
        };
        Ok(Self {
            login_id: field("loginId")?,
            url: field(if browser {
                "authUrl"
            } else {
                "verificationUrl"
            })?,
            code: if browser {
                String::new()
            } else {
                field("userCode")?
            },
            server,
            events,
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub async fn wait(&mut self, window: Duration) -> Result<bool, CodexError> {
        let wait = async {
            while let Some(incoming) = self.events.recv().await {
                match incoming {
                    Incoming::Notification { method, params }
                        if method == "account/login/completed"
                            && params["loginId"]
                                .as_str()
                                .is_none_or(|id| id == self.login_id) =>
                    {
                        let success = params
                            .get("success")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        if success {
                            return Ok(true);
                        }
                        let reason = params
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("the sign-in was not completed");
                        return Err(CodexError::Rejected(reason.to_owned()));
                    }
                    Incoming::Closed => return Err(CodexError::Closed),
                    _ => {}
                }
            }
            Err(CodexError::Closed)
        };
        tokio::time::timeout(window, wait)
            .await
            .map_err(|_| CodexError::TimedOut)?
    }

    pub async fn cancel(&self) {
        let _ = self
            .server
            .request(
                "account/login/cancel",
                json!({ "loginId": self.login_id }),
                REQUEST_TIMEOUT,
            )
            .await;
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{CodexModel, locate, models, parse_models, parse_status, status};

    #[test]
    fn a_signed_in_account_reports_its_plan() {
        let response = json!({
            "account": { "type": "chatgpt", "email": "a@b.c", "planType": "plus" },
            "requiresOpenaiAuth": true
        });
        let found = parse_status(&response);
        assert!(found.signed_in);
        assert_eq!(found.plan.as_deref(), Some("plus"));
        assert_eq!(found.method.as_deref(), Some("chatgpt"));
    }

    #[test]
    fn no_account_means_signed_out() {
        assert!(!parse_status(&json!({ "account": null })).signed_in);
        assert!(!parse_status(&json!({})).signed_in);
    }

    #[test]
    fn the_model_list_includes_hidden_chat_models_and_excludes_auto_review() {
        let response = json!({
            "data": [
                {
                    "model": "gpt-a", "displayName": "GPT A", "description": "fast",
                    "hidden": false, "isDefault": true,
                    "defaultReasoningEffort": "medium",
                    "supportedReasoningEfforts": [
                        { "reasoningEffort": "low", "description": "" },
                        { "reasoningEffort": "high", "description": "" }
                    ],
                    "inputModalities": ["text", "image"]
                },
                { "model": "gpt-b", "displayName": "GPT B", "hidden": true },
                { "model": "codex-auto-review", "hidden": true }
            ],
            "nextCursor": null
        });
        assert_eq!(
            parse_models(&response),
            vec![
                CodexModel {
                    id: "gpt-a".to_owned(),
                    display_name: "GPT A".to_owned(),
                    description: "fast".to_owned(),
                    efforts: vec!["low".to_owned(), "high".to_owned()],
                    default_effort: "medium".to_owned(),
                    is_default: true,
                    vision: true,
                },
                CodexModel {
                    id: "gpt-b".to_owned(),
                    display_name: "GPT B (hidden)".to_owned(),
                    description: String::new(),
                    efforts: vec![],
                    default_effort: String::new(),
                    is_default: false,
                    vision: false,
                }
            ]
        );
    }

    #[test]
    fn limits_follow_duration_and_prefer_the_codex_bucket() {
        let limits = super::parse_limits(&json!({"rateLimitsByLimitId":{"codex":{
            "primary":{"usedPercent":51,"resetsAt":500,"windowDurationMins":10080},
            "secondary":{"usedPercent":0,"resetsAt":100,"windowDurationMins":300}
        }}}));
        assert_eq!(limits.five_hour.unwrap().percent, 0);
        assert_eq!(limits.seven_day.unwrap().resets_at, 500);
        let fallback = super::parse_limits(&json!({"rateLimits":{
            "primary":{"usedPercent":101,"resetsAt":500,"windowDurationMins":300},
            "secondary":{"usedPercent":20,"resetsAt":500,"windowDurationMins":10080}
        }}));
        assert!(fallback.five_hour.is_none());
        assert_eq!(fallback.seven_day.unwrap().percent, 20);
    }

    #[tokio::test]
    #[ignore = "needs Codex installed and signed in"]
    async fn the_installed_command_lists_models_and_the_account() {
        let program = locate().expect("codex is installed");
        let found = models(&program).await.unwrap();
        assert_ne!(found, Vec::new());
        assert!(status(&program).await.unwrap().signed_in);
        super::rate_limits(&program).await.unwrap();
    }
}
