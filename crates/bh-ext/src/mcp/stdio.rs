use std::{
    collections::HashMap,
    path::Path,
    process::Stdio as ProcessStdio,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use bh_types::McpServerSpec;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{Mutex as AsyncMutex, oneshot},
};
use tokio_util::sync::CancellationToken;

use crate::ExtError;

use super::{ask::Questions, wire};

const MAX_STDERR_TAIL: usize = 2_000;
const CANCEL_NOTICE_TIMEOUT: Duration = Duration::from_secs(1);

type PendingInner = HashMap<u64, oneshot::Sender<Result<Value, ExtError>>>;
type Pending = Arc<Mutex<PendingInner>>;

pub struct Stdio {
    pub(super) events: Arc<super::Events>,
    pub(super) questions: Arc<Questions>,
    child: Child,
    stdin: Arc<AsyncMutex<ChildStdin>>,
    pending: Pending,
    next: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
    stderr: Arc<Mutex<String>>,
}

impl Stdio {
    fn command(spec: &McpServerSpec, cwd: Option<&Path>) -> Result<Command, ExtError> {
        let path = std::env::var_os("PATH");
        let (program, leading) = program_and_leading_args(&spec.command, path.as_deref());
        let mut command = Command::new(&program);
        bh_process::quiet(&mut command)
            .args(&leading)
            .args(&spec.args)
            .stdin(ProcessStdio::piped())
            .stdout(ProcessStdio::piped())
            .stderr(ProcessStdio::piped())
            .kill_on_drop(true);
        for variable in &spec.env {
            command.env(&variable.name, crate::expand(&variable.value)?);
        }
        bh_process::attribute_commits(&mut command);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        Ok(command)
    }

    pub fn spawn(spec: &McpServerSpec, cwd: Option<&Path>) -> Result<Self, ExtError> {
        let mut child = Self::command(spec, cwd)?.spawn().map_err(|error| {
            ExtError::Unavailable(format!("{} could not start: {error}", spec.command))
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| ExtError::Transport("the server has no stdin".to_owned()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ExtError::Transport("the server has no stdout".to_owned()))?;
        let stderr = child.stderr.take();
        let stdin = Arc::new(AsyncMutex::new(stdin));
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let stderr_tail = Arc::new(Mutex::new(String::new()));

        let reader_stdin = Arc::clone(&stdin);
        let reader_pending = Arc::clone(&pending);
        let events = Arc::new(super::Events::default());
        let reader_events = Arc::clone(&events);
        let questions: Arc<Questions> = Arc::default();
        let reader_questions = Arc::clone(&questions);
        let reader_alive = Arc::clone(&alive);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        if line.trim().is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<Value>(&line) {
                            Ok(message) => {
                                reader_events.capture(&message);
                                handle(message, &reader_pending, &reader_stdin, &reader_questions);
                            }
                            Err(error) => {
                                tracing::warn!(%error, "an mcp server wrote a line that is not json");
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        tracing::warn!(%error, "an mcp server stream ended with an error");
                        break;
                    }
                }
            }
            reader_alive.store(false, Ordering::SeqCst);
            let waiting: Vec<oneshot::Sender<Result<Value, ExtError>>> = {
                let mut waiting = reader_pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                waiting.drain().map(|(_, sender)| sender).collect()
            };
            for sender in waiting {
                let _ = sender.send(Err(ExtError::Unavailable(
                    "the server closed the connection".to_owned(),
                )));
            }
        });

        if let Some(stderr) = stderr {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::debug!(line = %line, "an mcp server wrote to stderr");
                    let mut tail = tail.lock().unwrap_or_else(PoisonError::into_inner);
                    tail.push_str(&line);
                    tail.push('\n');
                    if tail.len() > MAX_STDERR_TAIL {
                        let start = tail.ceil_char_boundary(tail.len() - MAX_STDERR_TAIL);
                        tail.drain(..start);
                    }
                }
            });
        }

        Ok(Self {
            events,
            questions,
            child,
            stdin,
            pending,
            next: Arc::new(AtomicU64::new(1)),
            alive,
            stderr: stderr_tail,
        })
    }

    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ExtError> {
        self.request_or_cancel(method, params, timeout, None).await
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub async fn request_cancellable(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Value, ExtError> {
        self.request_or_cancel(method, params, timeout, Some(cancel))
            .await
    }

    async fn request_or_cancel(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value, ExtError> {
        if !self.alive.load(Ordering::SeqCst) {
            return Err(self.closed());
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, sender);
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });
        let stdin = Arc::clone(&self.stdin);
        let attempt = async {
            write_line(&stdin, &message).await?;
            match receiver.await {
                Ok(result) => result,
                Err(_) => Err(self.closed()),
            }
        };
        let bounded = async {
            tokio::select! {
                result = attempt => result,
                () = self.questions.expired(timeout) => Err(ExtError::Timeout(format!(
                    "{method} took longer than {} seconds",
                    timeout.as_secs()
                ))),
            }
        };
        let outcome = match cancel {
            Some(cancel) => tokio::select! {
                outcome = bounded => outcome,
                () = cancel.cancelled() => Err(ExtError::Cancelled),
            },
            None => bounded.await,
        };
        if outcome.is_err() {
            self.pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
        }
        if matches!(outcome, Err(ExtError::Cancelled | ExtError::Timeout(_)))
            && method != "initialize"
        {
            let notice = wire::cancelled(id);
            let sent = write_line(&self.stdin, &notice);
            let _ = tokio::time::timeout(CANCEL_NOTICE_TIMEOUT, sent).await;
        }
        outcome
    }

    pub async fn notify(&self, message: Value) -> Result<(), ExtError> {
        write_line(&self.stdin, &message).await
    }

    fn closed(&self) -> ExtError {
        let tail = self
            .stderr
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .trim()
            .to_owned();
        if tail.is_empty() {
            ExtError::Unavailable("the server is no longer running".to_owned())
        } else {
            ExtError::Unavailable(format!("the server is no longer running: {tail}"))
        }
    }
}

impl Drop for Stdio {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        kill_process_tree(self.child.id());
        let _ = self.child.start_kill();
    }
}

#[cfg(windows)]
fn kill_process_tree(id: Option<u32>) {
    let Some(id) = id else {
        return;
    };
    let mut command = std::process::Command::new("taskkill");
    command
        .args(["/PID", &id.to_string(), "/T", "/F"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    bh_process::quiet_std(&mut command);
    if let Err(error) = command.spawn() {
        tracing::warn!(%error, id, "the server process tree could not be stopped");
    }
}

#[cfg(not(windows))]
fn kill_process_tree(_id: Option<u32>) {}

#[cfg(windows)]
fn program_and_leading_args(
    command: &str,
    path: Option<&std::ffi::OsStr>,
) -> (std::ffi::OsString, Vec<std::ffi::OsString>) {
    let Some(shim) = windows_shim(command, path) else {
        return (command.into(), Vec::new());
    };
    ("cmd".into(), vec!["/C".into(), shim.into_os_string()])
}

#[cfg(not(windows))]
fn program_and_leading_args(
    command: &str,
    _path: Option<&std::ffi::OsStr>,
) -> (std::ffi::OsString, Vec<std::ffi::OsString>) {
    (command.into(), Vec::new())
}

#[cfg(windows)]
fn windows_shim(command: &str, path: Option<&std::ffi::OsStr>) -> Option<std::path::PathBuf> {
    let candidate = Path::new(command);
    if let Some(extension) = candidate.extension() {
        let extension = extension.to_string_lossy().to_ascii_lowercase();
        return matches!(extension.as_str(), "cmd" | "bat").then(|| candidate.to_path_buf());
    }
    let path = path?;
    for directory in std::env::split_paths(path) {
        for extension in ["exe", "cmd", "bat"] {
            let probe = directory.join(format!("{command}.{extension}"));
            if probe.is_file() {
                return (extension != "exe").then_some(probe);
            }
        }
    }
    None
}

async fn write_line(stdin: &AsyncMutex<ChildStdin>, message: &Value) -> Result<(), ExtError> {
    let mut text = serde_json::to_string(message)
        .map_err(|error| ExtError::Protocol(format!("the request cannot be encoded: {error}")))?;
    text.push('\n');
    let mut stdin = stdin.lock().await;
    stdin.write_all(text.as_bytes()).await.map_err(|error| {
        ExtError::Transport(format!("the server cannot be written to: {error}"))
    })?;
    stdin
        .flush()
        .await
        .map_err(|error| ExtError::Transport(format!("the server cannot be written to: {error}")))
}

fn handle(
    message: Value,
    pending: &Mutex<PendingInner>,
    stdin: &Arc<AsyncMutex<ChildStdin>>,
    questions: &Arc<Questions>,
) {
    if message.get("method").is_some() {
        if message.get("id").is_some() {
            let questions = Arc::clone(questions);
            let stdin = Arc::clone(stdin);
            tokio::spawn(async move {
                if let Some(response) = questions.respond(&message).await {
                    let _ = write_line(&stdin, &response).await;
                }
            });
        } else {
            questions.withdraw(&message);
        }
        return;
    }
    let Some(id) = message.get("id").and_then(Value::as_u64) else {
        return;
    };
    let result = if let Some((code, message, data)) = wire::error_of(&message) {
        Err(ExtError::Rpc {
            code,
            message,
            data,
        })
    } else {
        Ok(message.get("result").cloned().unwrap_or(Value::Null))
    };
    let sender = pending
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&id);
    if let Some(sender) = sender {
        let _ = sender.send(result);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::ffi::OsString;

    use super::program_and_leading_args;

    fn scratch(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("bh-ext-shim-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn a_cmd_shim_is_run_through_cmd() {
        let directory = scratch("found");
        std::fs::write(directory.join("probe.cmd"), "@echo off\r\n").unwrap();
        let (program, leading) = program_and_leading_args("probe", Some(directory.as_os_str()));
        assert_eq!(program, OsString::from("cmd"));
        assert_eq!(leading.len(), 2);
        assert_eq!(leading[0], OsString::from("/C"));
        assert!(leading[1].to_string_lossy().ends_with("probe.cmd"));
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn an_exe_is_left_to_the_command_runner() {
        let directory = scratch("exe");
        std::fs::write(directory.join("probe.exe"), b"not a real exe").unwrap();
        let (program, leading) = program_and_leading_args("probe", Some(directory.as_os_str()));
        assert_eq!(program, OsString::from("probe"));
        assert_eq!(leading.len(), 0);
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn an_absolute_batch_file_is_run_through_cmd() {
        let directory = scratch("absolute");
        let script = directory.join("probe.bat");
        std::fs::write(&script, "@echo off\r\n").unwrap();
        let (program, leading) = program_and_leading_args(&script.display().to_string(), None);
        assert_eq!(program, OsString::from("cmd"));
        assert_eq!(leading.len(), 2);
        std::fs::remove_dir_all(directory).ok();
    }
}
