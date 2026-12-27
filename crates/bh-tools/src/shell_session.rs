use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use base64::Engine as _;
use bh_types::ErrorCode;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    sync::Mutex as AsyncMutex,
};
use tokio_util::sync::CancellationToken;

use crate::{OutputSink, guard::ToolError, shell::Shell, supervise::Stream};

const OUTPUT_LIMIT: usize = 1024 * 1024;

const POWERSHELL_INIT: &str = r"function global:Set-Location { Microsoft.PowerShell.Management\Set-Location @args; [Environment]::CurrentDirectory = (Get-Location).ProviderPath }
function global:Push-Location { Microsoft.PowerShell.Management\Push-Location @args; [Environment]::CurrentDirectory = (Get-Location).ProviderPath }
function global:Pop-Location { Microsoft.PowerShell.Management\Pop-Location @args; [Environment]::CurrentDirectory = (Get-Location).ProviderPath }
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$OutputEncoding = [Text.Encoding]::UTF8
[Environment]::CurrentDirectory = (Get-Location).ProviderPath";

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    session: String,
    root: PathBuf,
    shell: Shell,
}

#[derive(Default)]
struct ShellSlot {
    shell: AsyncMutex<Option<Session>>,
    removed: CancellationToken,
}

type Slot = Arc<ShellSlot>;

fn sessions() -> &'static Mutex<HashMap<Key, Slot>> {
    static SESSIONS: std::sync::OnceLock<Mutex<HashMap<Key, Slot>>> = std::sync::OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn slot(key: Key) -> Slot {
    let mut map = sessions().lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(map.entry(key).or_default())
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr: BufReader<ChildStderr>,
    shell: Shell,
    sequence: u64,
    alive: bool,
    cwd: PathBuf,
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
    fn spawn(shell: Shell, cwd: &Path) -> Result<Self, ToolError> {
        let (program, args) = shell.persistent_command();
        let mut command = Command::new(program);
        bh_process::quiet(&mut command);
        bh_process::attribute_commits(&mut command);
        let child = command
            .args(args)
            .current_dir(cwd)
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
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            stderr: BufReader::new(stderr),
            shell,
            sequence: 0,
            alive: true,
            cwd: cwd.to_path_buf(),
        })
    }

    fn script(&self, command: &str, sequence: u64) -> String {
        let init = if sequence == 1
            && matches!(self.shell, Shell::Pwsh | Shell::PowerShell | Shell::Auto)
        {
            format!("{POWERSHELL_INIT}\n")
        } else {
            String::new()
        };
        match self.shell {
            Shell::Pwsh | Shell::PowerShell | Shell::Auto => {
                let body = format!("{command}\n{STATUS_TRAILER}\n");
                let encoded = base64::engine::general_purpose::STANDARD.encode(body.as_bytes());
                format!(
                    "{init}$global:__bh_ok = $false\n$global:LASTEXITCODE = $null\n. ([scriptblock]::Create([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{encoded}'))))\n$__bh_code = if ($global:__bh_ok) {{ 0 }} elseif ($LASTEXITCODE -is [int] -and $LASTEXITCODE -ne 0) {{ $LASTEXITCODE }} else {{ 1 }}\nWrite-Output \"__BH_CWD_{sequence}__ $([Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes((Get-Location).ProviderPath)))\"\n[Console]::Error.WriteLine(\"__BH_STDERR_{sequence}__\")\nWrite-Output \"__BH_DONE_{sequence}__ $__bh_code\"\n"
                )
            }
            Shell::Cmd => format!(
                "{init}{command}\r\nset \"__bh_code=%errorlevel%\"\r\necho __BH_CWD_{sequence}__%CD%\r\necho __BH_STDERR_{sequence}__ 1>&2\r\necho __BH_DONE_{sequence}__ %__bh_code%\r\n"
            ),
            Shell::Bash => format!(
                "{init}{command}\n__bh_status=$?\nprintf '\\n__BH_CWD_{sequence}__%s\\n' \"$PWD\"\nprintf '__BH_STDERR_{sequence}__\\n' >&2\nprintf '\\n__BH_DONE_{sequence}__ %s\\n' \"$__bh_status\"\n"
            ),
        }
    }

    async fn execute(
        &mut self,
        command: &str,
        deadline: tokio::time::Instant,
        cancel: &CancellationToken,
        removed: &CancellationToken,
        sink: Option<&dyn OutputSink>,
    ) -> Outcome {
        let started = Instant::now();
        self.sequence = self.sequence.wrapping_add(1);
        let script = self.script(command, self.sequence);
        let mut capture = Capture::default();
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => None,
            () = removed.cancelled() => None,
            () = tokio::time::sleep_until(deadline) => None,
            result = self.exchange(&script, &mut capture, sink) => Some(result),
        };
        let elapsed = started.elapsed();
        let Capture { output, truncated } = capture;
        if let Some(Ok(code)) = result {
            return Outcome::Done {
                code,
                output,
                truncated,
                elapsed,
            };
        }
        self.kill().await;
        if let Some(Err(error)) = result {
            Outcome::Dead {
                output,
                truncated,
                elapsed,
                message: format!("the shell stopped: {error}"),
            }
        } else if cancel.is_cancelled() || removed.is_cancelled() {
            Outcome::Cancelled {
                output,
                truncated,
                elapsed,
            }
        } else {
            Outcome::TimedOut {
                output,
                truncated,
                elapsed,
            }
        }
    }

    async fn exchange(
        &mut self,
        script: &str,
        capture: &mut Capture,
        sink: Option<&dyn OutputSink>,
    ) -> std::io::Result<i32> {
        let sequence = self.sequence;
        let done = format!("__BH_DONE_{sequence}__ ");
        let errors_done = format!("__BH_STDERR_{sequence}__");
        let cwd = format!("__BH_CWD_{sequence}__");
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut code = None;
        let mut drained = false;
        let write = async {
            self.stdin.write_all(script.as_bytes()).await?;
            self.stdin.flush().await
        };
        tokio::pin!(write);
        let mut written = false;
        loop {
            tokio::select! {
                result = &mut write, if !written => {
                    result?;
                    written = true;
                }
                result = read_chunk(&mut self.stderr, &mut stderr), if !drained => {
                    let text = result?;
                    if let Some((prefix, _)) = text.split_once(&errors_done) {
                        capture.push(Stream::Stderr, prefix, sink);
                        drained = true;
                    } else if text.trim() != STATUS_TRAILER {
                        capture.push(Stream::Stderr, &text, sink);
                    }
                }
                result = read_chunk(&mut self.stdout, &mut stdout), if code.is_none() => {
                    let text = result?;
                    if let Some((prefix, encoded)) = text.split_once(&cwd) {
                        capture.push(Stream::Stdout, prefix, sink);
                        if let Some(path) = working_path(self.shell, encoded.trim()) {
                            self.cwd = path;
                        }
                    } else if let Some((prefix, value)) = text.split_once(&done) {
                        capture.push(Stream::Stdout, prefix, sink);
                        code = Some(exit_code(value));
                    } else {
                        capture.push(Stream::Stdout, &text, sink);
                    }
                }
            }
            if written
                && drained
                && let Some(code) = code
            {
                return Ok(code);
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
    let deadline = tokio::time::Instant::now() + timeout;
    let mut guard = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(ToolError::new(ErrorCode::Cancelled, "the command was cancelled before it started")),
        () = cell.removed.cancelled() => return Err(ToolError::new(ErrorCode::Cancelled, "the session was closed")),
        () = tokio::time::sleep_until(deadline) => return Err(ToolError::new(ErrorCode::ToolTimeout, "timed out waiting for the shell")),
        guard = cell.shell.lock() => guard,
    };
    if guard.as_ref().is_none_or(|session| !session.alive) {
        let cwd = guard
            .as_ref()
            .map(|session| session.cwd.clone())
            .filter(|cwd| cwd.is_dir())
            .unwrap_or_else(|| root.to_path_buf());
        *guard = Some(Session::spawn(shell, &cwd)?);
    }
    let Some(session) = guard.as_mut() else {
        return Err(ToolError::new(
            ErrorCode::Internal,
            "the shell session is unavailable",
        ));
    };
    let anchored = crate::shell::anchor_graph(command, &session.cwd, root);
    let outcome = session
        .execute(&anchored, deadline, cancel, &cell.removed, sink)
        .await;
    drop(guard);
    report_outcome(outcome, timeout, sink)
}

fn report_outcome(
    outcome: Outcome,
    timeout: Duration,
    sink: Option<&dyn OutputSink>,
) -> Result<String, ToolError> {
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
                    "the command ran longer than {} ms and the shell was restarted in its last working directory\n{}",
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
        slot.removed.cancel();
        if let Ok(mut guard) = slot.shell.try_lock()
            && let Some(mut shell) = guard.take()
        {
            let _ = shell.child.start_kill();
        }
    }
}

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
        slot.removed.cancel();
        if let Some(mut shell) = slot.shell.lock().await.take() {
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

const STATUS_TRAILER: &str = "$global:__bh_ok = $?";
const CHUNK_LIMIT: usize = 32 * 1024;

fn working_path(shell: Shell, encoded: &str) -> Option<PathBuf> {
    let path = if matches!(shell, Shell::Pwsh | Shell::PowerShell | Shell::Auto) {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()?;
        PathBuf::from(String::from_utf8(bytes).ok()?)
    } else {
        PathBuf::from(encoded)
    };
    path.is_dir().then_some(path)
}

async fn read_chunk(
    reader: &mut BufReader<impl AsyncRead + Unpin>,
    pending: &mut Vec<u8>,
) -> std::io::Result<String> {
    let remaining = CHUNK_LIMIT - pending.len();
    let count = reader
        .take(remaining as u64)
        .read_until(b'\n', pending)
        .await?;
    if count == 0 && pending.is_empty() {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    let mut end = pending.len();
    if end == CHUNK_LIMIT && pending.last() != Some(&b'\n') {
        end = pending
            .windows(5)
            .rposition(|bytes| bytes == b"__BH_")
            .filter(|offset| *offset > 0)
            .unwrap_or(end - 128);
        while end > 0 && pending[end] & 0xc0 == 0x80 {
            end -= 1;
        }
        if end == 0 {
            end = CHUNK_LIMIT - 128;
        }
    }
    let text = String::from_utf8_lossy(&pending[..end]).into_owned();
    pending.drain(..end);
    Ok(text)
}

#[derive(Default)]
struct Capture {
    output: String,
    truncated: bool,
}

impl Capture {
    fn push(&mut self, stream: Stream, text: &str, sink: Option<&dyn OutputSink>) {
        if self.truncated || text.is_empty() {
            return;
        }
        let room = OUTPUT_LIMIT - self.output.len();
        let end = text.floor_char_boundary(room.min(text.len()));
        self.truncated = end < text.len();
        if end > 0 {
            let kept = &text[..end];
            self.output.push_str(kept);
            if let Some(sink) = sink {
                sink.output(stream, kept);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio_util::sync::CancellationToken;

    use super::{exit_code, run};
    use crate::shell::Shell;

    #[tokio::test]
    async fn waiting_for_a_busy_shell_can_time_out_or_be_cancelled() {
        let root = std::env::temp_dir();
        let session = "queued-shell";
        let cell = super::slot(super::Key {
            session: session.into(),
            root: root.clone(),
            shell: Shell::PowerShell,
        });
        let guard = cell.shell.lock().await;
        let token = CancellationToken::new();
        let attempt = || {
            run(
                session,
                &root,
                Shell::PowerShell,
                "Get-Date",
                Duration::from_millis(10),
                &token,
                None,
            )
        };
        assert_eq!(
            attempt().await.unwrap_err().code,
            super::ErrorCode::ToolTimeout
        );
        token.cancel();
        assert_eq!(
            attempt().await.unwrap_err().code,
            super::ErrorCode::Cancelled
        );
        drop(guard);
        super::forget(session).await;
        assert!(cell.removed.is_cancelled());
    }

    #[test]
    fn truncation_reports_only_dropped_bytes() {
        let mut capture = super::Capture::default();
        capture.push(
            super::Stream::Stdout,
            &"a".repeat(super::OUTPUT_LIMIT),
            None,
        );
        assert!(!capture.truncated);
        capture.output.pop();
        capture.push(super::Stream::Stdout, "\u{11f}", None);
        assert!(capture.truncated);
        assert_eq!(capture.output.len(), super::OUTPUT_LIMIT - 1);
    }

    #[tokio::test]
    async fn a_long_unterminated_line_is_read_in_bounded_chunks() {
        let data = "x".repeat(super::CHUNK_LIMIT * 4);
        let mut reader = super::BufReader::new(data.as_bytes());
        let mut pending = Vec::new();
        let mut total = 0;
        while let Ok(chunk) = super::read_chunk(&mut reader, &mut pending).await {
            total += chunk.len();
            assert!(chunk.len() <= super::CHUNK_LIMIT);
        }
        assert_eq!(total, data.len());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn unterminated_output_and_errors_stay_with_their_command() {
        let root = std::env::temp_dir();
        let session = "shell-ordered-streams";
        let text = powershell(
            session,
            &root,
            "[Console]::Write('payload'); [Console]::Error.Write('diagnostic')",
        )
        .await
        .unwrap();
        assert!(
            text.contains("payload") && text.contains("diagnostic"),
            "{text}"
        );
        let next = powershell(session, &root, "'next'").await.unwrap();
        assert!(!next.contains("diagnostic"));
        super::forget(session).await;
    }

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
    async fn powershell(
        session: &str,
        root: &std::path::Path,
        command: &str,
    ) -> Result<String, String> {
        run(
            session,
            root,
            Shell::PowerShell,
            command,
            Duration::from_secs(20),
            &CancellationToken::new(),
            None,
        )
        .await
        .map_err(|error| error.message)
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn non_ascii_text_in_a_powershell_command_arrives_unchanged() {
        let root = std::env::temp_dir();
        let session = "powershell-unicode-test";
        let text = powershell(session, &root, "Write-Output 'çğışöü ÇĞİŞÖÜ'")
            .await
            .unwrap();
        assert!(text.contains("çğışöü ÇĞİŞÖÜ"), "{text}");
        let length = powershell(session, &root, "'çğış'.Length").await.unwrap();
        assert!(length.contains('4'), "{length}");
        super::forget(session).await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_failing_native_command_reports_its_own_exit_code() {
        let root = std::env::temp_dir();
        let session = "powershell-exit-code-test";
        let failed = powershell(session, &root, "cmd /c exit 5")
            .await
            .unwrap_err();
        assert!(failed.starts_with("exit 5"), "{failed}");
        let after = powershell(session, &root, "Get-Item definitely-missing-file")
            .await
            .unwrap_err();
        assert!(after.starts_with("exit 1"), "{after}");
        let fine = powershell(session, &root, "'ok'").await.unwrap();
        assert!(fine.starts_with("exit 0"), "{fine}");
        super::forget(session).await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_syntax_error_fails_the_command_and_leaves_the_shell_usable() {
        let root = std::env::temp_dir();
        let session = "powershell-syntax-test";
        let broken = powershell(session, &root, "@'\nnever closed")
            .await
            .unwrap_err();
        assert!(broken.starts_with("exit 1"), "{broken}");
        let next = powershell(session, &root, "$env:BH_AFTER = 'yes'; $env:BH_AFTER")
            .await
            .unwrap();
        assert!(next.contains("yes"), "{next}");
        let kept = powershell(session, &root, "$env:BH_AFTER").await.unwrap();
        assert!(kept.contains("yes"), "{kept}");
        super::forget(session).await;
    }

    #[cfg(windows)]
    fn scratch(name: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "bh-shell-session-{name}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub").join("file.txt"), "inside").unwrap();
        root
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn powershell_cd_updates_the_dotnet_current_directory() {
        if !crate::which("pwsh") {
            return;
        }
        let root = scratch("cwd");
        let session = "persistent-pwsh-cwd";
        let cancel = CancellationToken::new();
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            run(
                session,
                &root,
                Shell::Pwsh,
                "cd sub; [IO.File]::ReadAllText('file.txt')",
                Duration::from_secs(5),
                &cancel,
                None,
            ),
        )
        .await
        .expect("the command did not return")
        .unwrap();
        assert!(output.contains("inside"), "{output}");
        super::forget(session).await;
        std::fs::remove_dir_all(root).ok();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_timed_out_shell_restarts_in_the_last_working_directory() {
        if !crate::which("pwsh") {
            return;
        }
        let root = scratch("timeout");
        let session = "persistent-pwsh-timeout-cwd";
        let cancel = CancellationToken::new();
        tokio::time::timeout(
            Duration::from_secs(10),
            run(
                session,
                &root,
                Shell::Pwsh,
                "cd sub",
                Duration::from_secs(5),
                &cancel,
                None,
            ),
        )
        .await
        .expect("the cd did not return")
        .unwrap();
        let before = tokio::time::timeout(
            Duration::from_secs(10),
            run(
                session,
                &root,
                Shell::Pwsh,
                "(Get-Location).ProviderPath",
                Duration::from_secs(5),
                &cancel,
                None,
            ),
        )
        .await
        .expect("the before location did not return")
        .unwrap();
        assert!(
            before.trim().replace('\\', "/").ends_with("/sub"),
            "{before}"
        );
        let timed_out = tokio::time::timeout(
            Duration::from_secs(10),
            run(
                session,
                &root,
                Shell::Pwsh,
                "Start-Sleep -Seconds 5",
                Duration::from_secs(1),
                &cancel,
                None,
            ),
        )
        .await
        .expect("the timeout did not return");
        assert!(timed_out.is_err());
        let location = tokio::time::timeout(
            Duration::from_secs(10),
            run(
                session,
                &root,
                Shell::Pwsh,
                "(Get-Location).ProviderPath",
                Duration::from_secs(5),
                &cancel,
                None,
            ),
        )
        .await
        .expect("the location did not return")
        .unwrap();
        assert!(
            location.trim().replace('\\', "/").ends_with("/sub"),
            "{location}"
        );
        super::forget(session).await;
        std::fs::remove_dir_all(root).ok();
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
