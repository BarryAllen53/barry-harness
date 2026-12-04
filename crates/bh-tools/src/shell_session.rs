use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use bh_types::ErrorCode;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex as AsyncMutex,
};
use tokio_util::sync::CancellationToken;

use crate::{OutputSink, guard::ToolError, shell::Shell, supervise::Stream};

const OUTPUT_LIMIT: usize = 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    session: String,
    root: PathBuf,
    shell: Shell,
}

type Slot = Arc<AsyncMutex<Option<Session>>>;

fn sessions() -> &'static Mutex<HashMap<Key, Slot>> {
    static SESSIONS: std::sync::OnceLock<Mutex<HashMap<Key, Slot>>> = std::sync::OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn slot(key: Key) -> Slot {
    let mut map = sessions().lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(
        map.entry(key)
            .or_insert_with(|| Arc::new(AsyncMutex::new(None))),
    )
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    errors: Arc<Mutex<String>>,
    shell: Shell,
    sequence: u64,
    alive: bool,
}

enum Outcome {
    Done {
        code: i32,
        output: String,
        truncated: bool,
        elapsed: Duration,
    },
    TimedOut {
        output: String,
        truncated: bool,
        elapsed: Duration,
    },
    Cancelled {
        output: String,
        truncated: bool,
        elapsed: Duration,
    },
    Dead {
        output: String,
        truncated: bool,
        message: String,
        elapsed: Duration,
    },
}

impl Session {
    fn spawn(shell: Shell, root: &Path) -> Result<Self, ToolError> {
        let (program, args) = shell.persistent_command();
        let mut command = Command::new(program);
        bh_process::quiet(&mut command);
        let child = command
            .args(args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                ToolError::new(
                    ErrorCode::ToolFailed,
                    format!("the shell {program} could not start: {error}"),
                )
            })?;
        let mut child = child;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| ToolError::new(ErrorCode::Internal, "the shell stdin is unavailable"))?;
        let stdout = child.stdout.take().ok_or_else(|| {
            ToolError::new(ErrorCode::Internal, "the shell stdout is unavailable")
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            ToolError::new(ErrorCode::Internal, "the shell stderr is unavailable")
        })?;
        let errors = Arc::new(Mutex::new(String::new()));
        let sink = Arc::clone(&errors);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut line = Vec::new();
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => append_arc(&sink, &String::from_utf8_lossy(&line)),
                }
            }
        });
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            errors,
            shell,
            sequence: 0,
            alive: true,
        })
    }

    fn script(&self, command: &str, sequence: u64) -> String {
        match self.shell {
            Shell::Pwsh | Shell::PowerShell | Shell::Auto => {
                format!("{command}\nWrite-Output \"__BH_DONE_{sequence}__ $?\"\n")
            }
            Shell::Cmd => format!("{command}\r\necho __BH_DONE_{sequence}__ %errorlevel%\r\n"),
            Shell::Bash => format!("{command}\nprintf '\\n__BH_DONE_{sequence}__ %s\\n' \"$?\"\n"),
        }
    }

    async fn execute(
        &mut self,
        command: &str,
        timeout: Duration,
        cancel: &CancellationToken,
        sink: Option<&dyn OutputSink>,
    ) -> Outcome {
        self.sequence = self.sequence.wrapping_add(1);
        let sequence = self.sequence;
        let marker = format!("__BH_DONE_{sequence}__ ");
        let script = self.script(command, sequence);
        if self.stdin.write_all(script.as_bytes()).await.is_err()
            || self.stdin.flush().await.is_err()
        {
            self.alive = false;
            return Outcome::Dead {
                output: String::new(),
                truncated: false,
                message: "the shell stopped accepting commands".to_owned(),
                elapsed: Duration::ZERO,
            };
        }
        let started = Instant::now();
        let deadline = tokio::time::Instant::now() + timeout;
        let mut output = String::new();
        let mut truncated = false;
        let mut line = Vec::new();
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    let elapsed = started.elapsed();
                    self.kill().await;
                    let extra = take_errors(&self.errors);
                    collect(&mut output, &extra, &mut truncated);
                    return Outcome::Cancelled { output, truncated, elapsed };
                }
                () = tokio::time::sleep_until(deadline) => {
                    let elapsed = started.elapsed();
                    self.kill().await;
                    let extra = take_errors(&self.errors);
                    collect(&mut output, &extra, &mut truncated);
                    return Outcome::TimedOut { output, truncated, elapsed };
                }
                read = self.stdout.read_until(b'\n', &mut line) => {
                    match read {
                        Ok(0) | Err(_) => {
                            self.alive = false;
                            let extra = take_errors(&self.errors);
                            collect(&mut output, &extra, &mut truncated);
                            return Outcome::Dead {
                                output,
                                truncated,
                                message: "the shell exited".to_owned(),
                                elapsed: started.elapsed(),
                            };
                        }
                        Ok(_) => {
                            let text = String::from_utf8_lossy(&line);
                            let trimmed = text.trim_end_matches(['\r', '\n']);
                            if let Some(code) = trimmed
                                .find(&marker)
                                .map(|at| exit_code(&trimmed[at + marker.len()..]))
                            {
                                let extra = take_errors(&self.errors);
                                if let Some(sink) = sink
                                    && !extra.is_empty()
                                {
                                    sink.output(Stream::Stderr, &extra);
                                }
                                collect(&mut output, &extra, &mut truncated);
                                return Outcome::Done {
                                    code,
                                    output,
                                    truncated,
                                    elapsed: started.elapsed(),
                                };
                            }
                            if let Some(sink) = sink {
                                sink.output(Stream::Stdout, &text);
                            }
                            collect(&mut output, &text, &mut truncated);
                        }
                    }
                    line.clear();
                }
            }
        }
    }

    async fn kill(&mut self) {
        self.alive = false;
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

pub async fn run(
    session: &str,
    root: &Path,
    shell: Shell,
    command: &str,
    timeout: Duration,
    cancel: &CancellationToken,
    sink: Option<&dyn OutputSink>,
) -> Result<String, ToolError> {
    let key = Key {
        session: session.to_owned(),
        root: root.to_path_buf(),
        shell,
    };
    let cell = slot(key);
    let mut guard = cell.lock().await;
    if guard.as_ref().is_none_or(|session| !session.alive) {
        *guard = Some(Session::spawn(shell, root)?);
    }
    let Some(session) = guard.as_mut() else {
        return Err(ToolError::new(
            ErrorCode::Internal,
            "the shell session is unavailable",
        ));
    };
    let outcome = session.execute(command, timeout, cancel, sink).await;
    match outcome {
        Outcome::Done {
            code,
            mut output,
            truncated,
            elapsed,
        } => {
            if let Some(sink) = sink {
                sink.exit(Some(code), elapsed, truncated);
            }
            if truncated {
                output.push_str("\n[the rest of the output was not kept]");
            }
            let text = crate::truncate::middle(&output);
            if code == 0 {
                Ok(if text.trim().is_empty() {
                    "exit 0, no output".to_owned()
                } else {
                    format!("exit 0\n{text}")
                })
            } else {
                Err(ToolError::new(
                    ErrorCode::ToolFailed,
                    format!("exit {code}\n{text}"),
                ))
            }
        }
        Outcome::TimedOut {
            output,
            truncated,
            elapsed,
        } => {
            if let Some(sink) = sink {
                sink.exit(None, elapsed, truncated);
            }
            Err(ToolError::new(
                ErrorCode::ToolTimeout,
                format!(
                    "the command ran longer than {} ms and the shell was restarted\n{}",
                    timeout.as_millis(),
                    crate::truncate::middle(&output)
                ),
            ))
        }
        Outcome::Cancelled {
            output,
            truncated,
            elapsed,
        } => {
            if let Some(sink) = sink {
                sink.exit(None, elapsed, truncated);
            }
            Err(ToolError::new(
                ErrorCode::Cancelled,
                format!(
                    "the command was stopped\n{}",
                    crate::truncate::middle(&output)
                ),
            ))
        }
        Outcome::Dead {
            output,
            truncated,
            message,
            elapsed,
        } => {
            if let Some(sink) = sink {
                sink.exit(None, elapsed, truncated);
            }
            Err(ToolError::new(
                ErrorCode::ToolFailed,
                format!("{message}\n{}", crate::truncate::middle(&output)),
            ))
        }
    }
}

pub fn shutdown() {
    let slots: Vec<Slot> = {
        let mut map = sessions().lock().unwrap_or_else(PoisonError::into_inner);
        map.drain().map(|(_, slot)| slot).collect()
    };
    for slot in slots {
        if let Ok(mut guard) = slot.try_lock()
            && let Some(mut shell) = guard.take()
        {
            let _ = shell.child.start_kill();
        }
    }
}

#[cfg(test)]
pub async fn forget(session: &str) {
    let slots: Vec<Slot> = {
        let mut map = sessions().lock().unwrap_or_else(PoisonError::into_inner);
        let keys: Vec<Key> = map
            .keys()
            .filter(|key| key.session == session)
            .cloned()
            .collect();
        keys.into_iter()
            .filter_map(|key| map.remove(&key))
            .collect()
    };
    for slot in slots {
        if let Some(mut shell) = slot.lock().await.take() {
            shell.kill().await;
        }
    }
}

fn exit_code(value: &str) -> i32 {
    match value.trim() {
        "True" => 0,
        "False" => 1,
        value => value.parse().unwrap_or(1),
    }
}

fn append(target: &mut String, text: &str) {
    if target.len() >= OUTPUT_LIMIT {
        return;
    }
    let room = OUTPUT_LIMIT - target.len();
    if text.len() <= room {
        target.push_str(text);
    } else {
        let mut cut = room;
        while cut > 0 && !text.is_char_boundary(cut) {
            cut -= 1;
        }
        target.push_str(&text[..cut]);
    }
}

fn collect(target: &mut String, text: &str, truncated: &mut bool) {
    append(target, text);
    if target.len() >= OUTPUT_LIMIT {
        *truncated = true;
    }
}

fn append_arc(target: &Arc<Mutex<String>>, text: &str) {
    let mut buffer = target.lock().unwrap_or_else(PoisonError::into_inner);
    append(&mut buffer, text);
}

fn take_errors(target: &Arc<Mutex<String>>) -> String {
    std::mem::take(&mut *target.lock().unwrap_or_else(PoisonError::into_inner))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio_util::sync::CancellationToken;

    use super::{exit_code, run};
    use crate::shell::Shell;

    #[test]
    fn exit_codes_understand_powershell_and_numbers() {
        assert_eq!(exit_code("True"), 0);
        assert_eq!(exit_code("False"), 1);
        assert_eq!(exit_code("0"), 0);
        assert_eq!(exit_code("2"), 2);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn the_shell_keeps_state_between_commands() {
        let root = std::env::temp_dir();
        let cancel = CancellationToken::new();
        let first = tokio::time::timeout(
            Duration::from_secs(5),
            run(
                "persistent-shell-test",
                &root,
                Shell::Cmd,
                "set BH_STATE=kept",
                Duration::from_secs(3),
                &cancel,
                None,
            ),
        )
        .await
        .expect("the first command did not return")
        .unwrap();
        assert_ne!(first, "");
        let second = tokio::time::timeout(
            Duration::from_secs(5),
            run(
                "persistent-shell-test",
                &root,
                Shell::Cmd,
                "echo %BH_STATE%",
                Duration::from_secs(3),
                &cancel,
                None,
            ),
        )
        .await
        .expect("the second command did not return")
        .unwrap();
        assert!(second.contains("kept"), "{second}");
        super::forget("persistent-shell-test").await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn the_powershell_shell_keeps_state_between_commands() {
        if !crate::which("pwsh") {
            return;
        }
        let root = std::env::temp_dir();
        let cancel = CancellationToken::new();
        let session = "persistent-pwsh-test";
        let first = tokio::time::timeout(
            Duration::from_secs(10),
            run(
                session,
                &root,
                Shell::Pwsh,
                "$env:BH_STATE='kept'",
                Duration::from_secs(5),
                &cancel,
                None,
            ),
        )
        .await
        .expect("the first command did not return")
        .unwrap();
        assert_ne!(first, "");
        let second = tokio::time::timeout(
            Duration::from_secs(10),
            run(
                session,
                &root,
                Shell::Pwsh,
                "Write-Output $env:BH_STATE",
                Duration::from_secs(5),
                &cancel,
                None,
            ),
        )
        .await
        .expect("the second command did not return")
        .unwrap();
        assert!(second.contains("kept"), "{second}");
        super::forget(session).await;
    }
}
