mod event;
mod provider;

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{Mutex, mpsc},
    time::timeout,
};

pub use event::{CliEvent, CliEventKind, CliUsage, LimitWindow, parse_line};
pub use provider::{ClaudeCliProvider, ClaudeLive, live};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error("the claude command was not found; install Claude Code and run claude auth login")]
    NotInstalled,
    #[error("the claude command could not be started: {0}")]
    Spawn(std::io::Error),
    #[error("the claude command could not be written to: {0}")]
    Write(std::io::Error),
    #[error("the claude command closed before it answered")]
    Closed,
    #[error("the claude command did not answer in time")]
    TimedOut,
    #[error("the claude command answered with something unexpected: {0}")]
    Protocol(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliModel {
    pub value: String,
    pub resolved: String,
    pub display_name: String,
    pub description: String,
    pub efforts: Vec<String>,
    pub fast_mode: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuthStatus {
    pub logged_in: bool,
    pub method: Option<String>,
    pub email: Option<String>,
    pub plan: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SessionConfig {
    pub program: PathBuf,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub max_output_tokens: u32,
    pub permission_mode: Option<String>,
    pub resume: Option<String>,
    pub mcp_config: Option<PathBuf>,
    pub setting_sources: Option<String>,
    pub tools: Option<String>,
    pub system_prompt_file: Option<PathBuf>,
    pub persist: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PermissionAnswer {
    Allow { input: Value },
    Deny { message: String },
}

pub fn locate() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let names: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd"]
    } else {
        &["claude"]
    };
    std::env::split_paths(&path)
        .flat_map(|directory| names.iter().map(move |name| directory.join(name)))
        .find(|candidate| candidate.is_file())
}

fn base_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    bh_process::quiet(&mut command);
    command
}

pub async fn auth_status(program: &Path) -> Result<AuthStatus, CliError> {
    let mut command = Command::new(program);
    command.args(["auth", "status"]).kill_on_drop(true);
    bh_process::quiet(&mut command);
    let output = timeout(HANDSHAKE_TIMEOUT, command.output())
        .await
        .map_err(|_| CliError::TimedOut)?
        .map_err(CliError::Spawn)?;
    let value: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| CliError::Protocol(error.to_string()))?;
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    Ok(AuthStatus {
        logged_in: value
            .get("loggedIn")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        method: text("authMethod"),
        email: text("email"),
        plan: text("subscriptionType"),
    })
}

fn parse_models(response: &Value) -> Vec<CliModel> {
    let text = |model: &Value, key: &str| {
        model
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    response
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|model| model.get("value").and_then(Value::as_str).is_some())
        .map(|model| CliModel {
            value: text(model, "value"),
            resolved: text(model, "resolvedModel"),
            display_name: text(model, "displayName"),
            description: text(model, "description"),
            efforts: model
                .get("supportedEffortLevels")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|level| level.as_str().map(str::to_owned))
                .collect(),
            fast_mode: model
                .get("supportsFastMode")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
        .collect()
}

async fn handshake(program: &Path) -> Result<Vec<CliModel>, CliError> {
    let mut child = base_command(program)
        .args(["--no-session-persistence", "--tools", ""])
        .spawn()
        .map_err(CliError::Spawn)?;
    let mut stdin = child.stdin.take().ok_or(CliError::Closed)?;
    let stdout = child.stdout.take().ok_or(CliError::Closed)?;
    let request = json!({
        "type": "control_request",
        "request_id": "models",
        "request": { "subtype": "initialize" }
    });
    stdin
        .write_all(format!("{request}\n").as_bytes())
        .await
        .map_err(CliError::Write)?;
    stdin.flush().await.map_err(CliError::Write)?;
    let mut lines = BufReader::new(stdout).lines();
    while let Some(line) = lines.next_line().await.map_err(CliError::Write)? {
        let Ok(object) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if object.get("type").and_then(Value::as_str) != Some("control_response") {
            continue;
        }
        let response = object.get("response").unwrap_or(&Value::Null);
        if response.get("subtype").and_then(Value::as_str) != Some("success") {
            let reason = response
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("the initialize request failed");
            return Err(CliError::Protocol(reason.to_owned()));
        }
        return Ok(parse_models(
            response.get("response").unwrap_or(&Value::Null),
        ));
    }
    Err(CliError::Closed)
}

pub async fn models(program: &Path) -> Result<Vec<CliModel>, CliError> {
    timeout(HANDSHAKE_TIMEOUT, handshake(program))
        .await
        .map_err(|_| CliError::TimedOut)?
}

pub struct Login {
    stdin: ChildStdin,
    url: String,
    _child: Child,
}

fn authorize_url(line: &str) -> Option<String> {
    line.split_whitespace()
        .find(|word| word.starts_with("https://claude.ai/oauth/authorize"))
        .map(str::to_owned)
}

impl Login {
    pub async fn start(program: &Path) -> Result<Self, CliError> {
        let mut command = Command::new(program);
        command
            .args(["auth", "login", "--claudeai"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        bh_process::quiet(&mut command);
        let mut child = command.spawn().map_err(CliError::Spawn)?;
        let stdin = child.stdin.take().ok_or(CliError::Closed)?;
        let stdout = child.stdout.take().ok_or(CliError::Closed)?;
        let mut lines = BufReader::new(stdout).lines();
        let find = async {
            while let Some(line) = lines.next_line().await.map_err(CliError::Write)? {
                if let Some(url) = authorize_url(&line) {
                    return Ok(url);
                }
            }
            Err(CliError::Closed)
        };
        let url = timeout(HANDSHAKE_TIMEOUT, find)
            .await
            .map_err(|_| CliError::TimedOut)??;
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
        Ok(Self {
            stdin,
            url,
            _child: child,
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub async fn submit_code(&mut self, code: &str) -> Result<(), CliError> {
        self.stdin
            .write_all(format!("{}\n", code.trim()).as_bytes())
            .await
            .map_err(CliError::Write)?;
        self.stdin.flush().await.map_err(CliError::Write)
    }
}

pub async fn logout(program: &Path) -> Result<(), CliError> {
    let mut command = Command::new(program);
    command.args(["auth", "logout"]).kill_on_drop(true);
    bh_process::quiet(&mut command);
    timeout(HANDSHAKE_TIMEOUT, command.output())
        .await
        .map_err(|_| CliError::TimedOut)?
        .map_err(CliError::Spawn)?;
    Ok(())
}

pub async fn wait_until_signed_in(
    program: &Path,
    window: Duration,
) -> Result<AuthStatus, CliError> {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let status = auth_status(program).await?;
        if status.logged_in || tokio::time::Instant::now() >= deadline {
            return Ok(status);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

pub struct Session {
    stdin: Mutex<ChildStdin>,
    next_request: AtomicU64,
    _child: Child,
}

impl Session {
    pub fn start(
        config: &SessionConfig,
    ) -> Result<(Arc<Self>, mpsc::Receiver<CliEvent>), CliError> {
        let mut command = base_command(&config.program);
        command.env(
            "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
            config.max_output_tokens.to_string(),
        );
        command.current_dir(&config.cwd).args([
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
        ]);
        for (flag, value) in [
            ("--model", config.model.as_deref()),
            ("--effort", config.effort.as_deref()),
            ("--permission-mode", config.permission_mode.as_deref()),
            ("--resume", config.resume.as_deref()),
            ("--setting-sources", config.setting_sources.as_deref()),
            ("--tools", config.tools.as_deref()),
        ] {
            if let Some(value) = value {
                command.arg(flag).arg(value);
            }
        }
        if !config.persist {
            command.arg("--no-session-persistence");
        }
        if let Some(path) = &config.system_prompt_file {
            command.arg("--system-prompt-file").arg(path);
        }
        if let Some(path) = &config.mcp_config {
            command.arg("--mcp-config").arg(path);
        }
        bh_process::attribute_commits(&mut command);
        let mut child = command.spawn().map_err(CliError::Spawn)?;
        let stdin = child.stdin.take().ok_or(CliError::Closed)?;
        let stdout = child.stdout.take().ok_or(CliError::Closed)?;
        let (sender, receiver) = mpsc::channel(256);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                for event in parse_line(&line) {
                    if sender.send(event).await.is_err() {
                        return;
                    }
                }
            }
            let _ = sender
                .send(CliEvent {
                    parent: None,
                    kind: CliEventKind::Closed,
                })
                .await;
        });
        Ok((
            Arc::new(Self {
                stdin: Mutex::new(stdin),
                next_request: AtomicU64::new(1),
                _child: child,
            }),
            receiver,
        ))
    }

    async fn write(&self, message: &Value) -> Result<(), CliError> {
        let mut stdin = self.stdin.lock().await;
        stdin
            .write_all(format!("{message}\n").as_bytes())
            .await
            .map_err(CliError::Write)?;
        stdin.flush().await.map_err(CliError::Write)
    }

    pub async fn send_user(&self, text: &str) -> Result<(), CliError> {
        self.write(&json!({
            "type": "user",
            "message": { "role": "user", "content": text }
        }))
        .await
    }

    pub async fn send_user_blocks(&self, content: Vec<Value>) -> Result<(), CliError> {
        self.write(&json!({
            "type": "user",
            "message": { "role": "user", "content": content }
        }))
        .await
    }

    pub async fn answer(&self, request_id: &str, answer: PermissionAnswer) -> Result<(), CliError> {
        let response = match answer {
            PermissionAnswer::Allow { input } => {
                json!({ "behavior": "allow", "updatedInput": input })
            }
            PermissionAnswer::Deny { message } => {
                json!({ "behavior": "deny", "message": message })
            }
        };
        self.write(&json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": request_id,
                "response": response
            }
        }))
        .await
    }

    pub async fn interrupt(&self) -> Result<(), CliError> {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        self.write(&json!({
            "type": "control_request",
            "request_id": format!("interrupt-{id}"),
            "request": { "subtype": "interrupt" }
        }))
        .await
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        CliEventKind, CliModel, PermissionAnswer, Session, SessionConfig, locate, models,
        parse_models,
    };

    fn config(tools: &str) -> SessionConfig {
        SessionConfig {
            program: locate().expect("claude is installed"),
            cwd: std::env::temp_dir(),
            model: Some("sonnet".to_owned()),
            effort: Some("low".to_owned()),
            max_output_tokens: 4096,
            permission_mode: None,
            resume: None,
            mcp_config: None,
            setting_sources: Some(String::new()),
            tools: Some(tools.to_owned()),
            system_prompt_file: None,
            persist: false,
        }
    }

    #[tokio::test]
    #[ignore = "needs Claude Code installed and signed in"]
    async fn a_session_asks_before_a_tool_and_finishes_once_answered() {
        let (session, mut events) = Session::start(&config("Write")).unwrap();
        let target = std::env::temp_dir().join("bh-claude-cli-probe.txt");
        let _ = std::fs::remove_file(&target);
        session
            .send_user(&format!(
                "Create the file {} containing hello with the Write tool, then say done.",
                target.display()
            ))
            .await
            .unwrap();
        let mut asked = false;
        let mut finished = false;
        while let Some(event) = events.recv().await {
            match event.kind {
                CliEventKind::Permission {
                    request_id, input, ..
                } => {
                    asked = true;
                    session
                        .answer(&request_id, PermissionAnswer::Allow { input })
                        .await
                        .unwrap();
                }
                CliEventKind::Finished { ok, .. } => {
                    finished = ok;
                    break;
                }
                CliEventKind::Closed => break,
                _ => {}
            }
        }
        assert!(asked && finished);
        assert_eq!(std::fs::read_to_string(&target).unwrap().trim(), "hello");
        let _ = std::fs::remove_file(&target);
    }

    #[tokio::test]
    #[ignore = "needs Claude Code installed and signed in"]
    async fn a_denied_tool_is_not_run_and_the_turn_still_ends() {
        let (session, mut events) = Session::start(&config("Write")).unwrap();
        let target = std::env::temp_dir().join("bh-claude-cli-denied.txt");
        let _ = std::fs::remove_file(&target);
        session
            .send_user(&format!(
                "Create the file {} containing hello with the Write tool.",
                target.display()
            ))
            .await
            .unwrap();
        while let Some(event) = events.recv().await {
            match event.kind {
                CliEventKind::Permission { request_id, .. } => {
                    session
                        .answer(
                            &request_id,
                            PermissionAnswer::Deny {
                                message: "The user declined.".to_owned(),
                            },
                        )
                        .await
                        .unwrap();
                }
                CliEventKind::Finished { .. } | CliEventKind::Closed => break,
                _ => {}
            }
        }
        assert!(!target.exists());
    }

    #[tokio::test]
    #[ignore = "needs Claude Code installed and signed in"]
    async fn an_interrupt_ends_a_running_turn() {
        let (session, mut events) = Session::start(&config("")).unwrap();
        session
            .send_user("Write a very long story of at least 3000 words about a lighthouse.")
            .await
            .unwrap();
        let mut interrupted = false;
        let mut ended = false;
        while let Some(event) = events.recv().await {
            match event.kind {
                CliEventKind::TextDelta { .. } if !interrupted => {
                    interrupted = true;
                    session.interrupt().await.unwrap();
                }
                CliEventKind::Finished { .. } | CliEventKind::Closed => {
                    ended = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(interrupted && ended);
    }

    #[test]
    fn the_sign_in_address_is_found_in_the_printed_line() {
        assert_eq!(
            super::authorize_url("visit: https://claude.ai/oauth/authorize?x=1"),
            Some("https://claude.ai/oauth/authorize?x=1".to_owned())
        );
        assert_eq!(super::authorize_url("Opening browser to sign in"), None);
        assert_eq!(
            super::authorize_url("https://example.com/oauth/authorize"),
            None
        );
    }

    #[test]
    fn the_model_list_keeps_value_effort_levels_and_fast_mode() {
        let response = json!({"models":[
            {"value":"sonnet","resolvedModel":"claude-sonnet-5-5","displayName":"Sonnet","description":"Sonnet 5.5","supportedEffortLevels":["low","high"]},
            {"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Opus","description":"Opus 5.5","supportsFastMode":true},
            {"displayName":"No value"}
        ]});
        assert_eq!(
            parse_models(&response),
            vec![
                CliModel {
                    value: "sonnet".to_owned(),
                    resolved: "claude-sonnet-5-5".to_owned(),
                    display_name: "Sonnet".to_owned(),
                    description: "Sonnet 5.5".to_owned(),
                    efforts: vec!["low".to_owned(), "high".to_owned()],
                    fast_mode: false
                },
                CliModel {
                    value: "opus".to_owned(),
                    resolved: "claude-opus-5-5".to_owned(),
                    display_name: "Opus".to_owned(),
                    description: "Opus 5.5".to_owned(),
                    efforts: Vec::new(),
                    fast_mode: true
                }
            ]
        );
        assert_eq!(parse_models(&json!({})), Vec::new());
    }

    #[tokio::test]
    #[ignore = "needs Claude Code installed on this machine"]
    async fn the_installed_command_lists_models() {
        let program = locate().expect("claude is installed");
        let list = models(&program).await.unwrap();
        assert!(list.iter().any(|model| !model.resolved.is_empty()));
    }
}
