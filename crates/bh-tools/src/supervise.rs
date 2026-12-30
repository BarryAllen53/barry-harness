use std::{
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use bh_types::ErrorCode;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use crate::guard::ToolError;

pub const DEFAULT_OUTPUT_LIMIT: usize = 1024 * 1024;
const TAIL_LIMIT: usize = 256 * 1024;
const READ_CHUNK: usize = 8 * 1024;
const CHANNEL_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub deadline: Duration,
    pub limit: usize,
    pub env: Vec<(String, String)>,
}

impl Spec {
    pub fn new(program: impl Into<String>, cwd: PathBuf, deadline: Duration) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd,
            deadline,
            limit: DEFAULT_OUTPUT_LIMIT,
            env: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Output {
    pub code: Option<i32>,
    pub duration: Duration,
    pub stdout_bytes: u64,
    pub stderr_bytes: u64,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finished {
    Exited,
    TimedOut,
    Cancelled,
}

struct Tally {
    stdout: AtomicU64,
    stderr: AtomicU64,
    truncated: AtomicBool,
}

impl Tally {
    fn new() -> Self {
        Self {
            stdout: AtomicU64::new(0),
            stderr: AtomicU64::new(0),
            truncated: AtomicBool::new(false),
        }
    }

    fn count(&self, stream: Stream, bytes: usize) {
        let counter = match stream {
            Stream::Stdout => &self.stdout,
            Stream::Stderr => &self.stderr,
        };
        counter.fetch_add(bytes as u64, Ordering::Relaxed);
    }
}

fn spawn(spec: &Spec, piped_stdin: bool) -> Result<Child, ToolError> {
    let program = bh_process::resolve_program(&spec.program);
    let mut command = if crate::sandbox::enabled() {
        let wrapped = crate::sandbox::wrap(program, &spec.args, &spec.cwd)?;
        let mut command = Command::new(wrapped.program);
        command
            .args(wrapped.args)
            .env("TEMP", &wrapped.scratch)
            .env("TMP", &wrapped.scratch);
        command
    } else {
        let mut command = Command::new(program);
        command.args(&spec.args);
        command
    };
    bh_process::quiet(&mut command).envs(
        spec.env
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str())),
    );
    bh_process::attribute_commits(&mut command);
    command
        .current_dir(&spec.cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if piped_stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            ToolError::new(
                ErrorCode::ToolFailed,
                format!("{} could not start: {error}", spec.program),
            )
        })
}

pub async fn run(
    spec: &Spec,
    cancel: &CancellationToken,
    sink: impl FnMut(Stream, &str),
    input: Option<mpsc::Receiver<String>>,
) -> Result<(Finished, Output), ToolError> {
    run_with_start(spec, cancel, sink, input, &mut None).await
}

#[allow(clippy::too_many_lines)]
pub async fn run_with_start(
    spec: &Spec,
    cancel: &CancellationToken,
    mut sink: impl FnMut(Stream, &str),
    input: Option<mpsc::Receiver<String>>,
    ready: &mut Option<tokio::sync::oneshot::Sender<()>>,
) -> Result<(Finished, Output), ToolError> {
    let started = Instant::now();
    if cancel.is_cancelled() {
        return Ok((Finished::Cancelled, Output::default()));
    }
    let mut child = spawn(spec, input.is_some())?;
    if let Some(ready) = ready.take() {
        ready.send(()).ok();
    }
    let mut writer = None;
    if let Some(mut input) = input
        && let Some(mut stdin) = child.stdin.take()
    {
        writer = Some(tokio::spawn(async move {
            while let Some(text) = input.recv().await {
                if stdin.write_all(text.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        }));
    }
    let tally = Arc::new(Tally::new());
    let (sender, mut receiver) = mpsc::channel::<(Stream, Vec<u8>)>(CHANNEL_DEPTH);
    let mut readers = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        readers.push(tokio::spawn(read(
            stdout,
            Stream::Stdout,
            sender.clone(),
            Arc::clone(&tally),
            spec.limit,
        )));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.push(tokio::spawn(read(
            stderr,
            Stream::Stderr,
            sender.clone(),
            Arc::clone(&tally),
            spec.limit,
        )));
    }
    drop(sender);

    let mut stdout_decoder = Decoder::default();
    let mut stderr_decoder = Decoder::default();
    let deadline = if spec.deadline.is_zero() {
        Duration::from_hours(24)
    } else {
        spec.deadline
    };
    let mut waited = Box::pin(tokio::time::sleep(deadline));
    let mut finished = loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break Finished::Cancelled,
            () = &mut waited => break Finished::TimedOut,
            item = receiver.recv() => match item {
                Some((stream, bytes)) => {
                    let decoder = match stream {
                        Stream::Stdout => &mut stdout_decoder,
                        Stream::Stderr => &mut stderr_decoder,
                    };
                    for text in decoder.push(&bytes) {
                        sink(stream, &text);
                    }
                }
                None => break Finished::Exited,
            },
        }
    };
    if finished != Finished::Exited {
        kill_tree(&mut child).await;
    }
    let status = if finished == Finished::Exited {
        tokio::select! {
            biased;
            status = child.wait() => status.ok().and_then(|status| status.code()),
            () = cancel.cancelled() => {
                finished = Finished::Cancelled;
                kill_tree(&mut child).await;
                child.wait().await.ok().and_then(|status| status.code())
            }
            () = &mut waited => {
                finished = Finished::TimedOut;
                kill_tree(&mut child).await;
                child.wait().await.ok().and_then(|status| status.code())
            }
        }
    } else {
        child.wait().await.ok().and_then(|status| status.code())
    };
    for reader in readers {
        reader.abort();
    }
    if let Some(writer) = writer {
        writer.abort();
    }
    for text in stdout_decoder.finish() {
        sink(Stream::Stdout, &text);
    }
    for text in stderr_decoder.finish() {
        sink(Stream::Stderr, &text);
    }
    Ok((
        finished,
        Output {
            code: status,
            duration: started.elapsed(),
            stdout_bytes: tally.stdout.load(Ordering::Relaxed),
            stderr_bytes: tally.stderr.load(Ordering::Relaxed),
            truncated: tally.truncated.load(Ordering::Relaxed),
        },
    ))
}

async fn read<R>(
    stream: R,
    tag: Stream,
    sender: mpsc::Sender<(Stream, Vec<u8>)>,
    tally: Arc<Tally>,
    limit: usize,
) where
    R: AsyncRead + Unpin,
{
    let mut reader = BufReader::new(stream);
    let mut buffer = vec![0_u8; READ_CHUNK];
    let mut sent = 0_usize;
    let mut tail = Tail::default();
    loop {
        let read = reader.read(&mut buffer).await.unwrap_or(0);
        if read == 0 {
            break;
        }
        tally.count(tag, read);
        let take = read.min(limit.saturating_sub(sent));
        tail.push(&buffer[take..read]);
        if tail.dropped > 0 {
            tally.truncated.store(true, Ordering::Relaxed);
        }
        sent += take;
        if take > 0 && sender.send((tag, buffer[..take].to_vec())).await.is_err() {
            return;
        }
    }
    let rest = tail.finish();
    if !rest.is_empty() {
        let _ = sender.send((tag, rest)).await;
    }
}

#[derive(Default)]
pub(crate) struct Tail {
    bytes: std::collections::VecDeque<u8>,
    pub(crate) dropped: usize,
}

impl Tail {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.bytes.extend(bytes);
        let extra = self.bytes.len().saturating_sub(TAIL_LIMIT);
        self.bytes.drain(..extra);
        self.dropped += extra;
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        let mut bytes: Vec<u8> = self.bytes.into();
        if self.dropped == 0 {
            return bytes;
        }
        let partial = bytes
            .iter()
            .take_while(|byte| **byte & 0xc0 == 0x80)
            .count();
        bytes.drain(..partial);
        let mut text = format!(
            "\n[{} bytes omitted from the middle of the output]\n",
            self.dropped + partial
        )
        .into_bytes();
        text.append(&mut bytes);
        text
    }
}

pub async fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    if let Some(id) = child.id() {
        let mut command = Command::new("taskkill");
        let _ = bh_process::quiet(&mut command)
            .args(["/PID", &id.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .status()
            .await;
    }
    let _ = child.start_kill();
}

#[derive(Default)]
struct Decoder {
    pending: Vec<u8>,
}

impl Decoder {
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(text) => {
                    if !text.is_empty() {
                        out.push(text.to_owned());
                    }
                    self.pending.clear();
                    return out;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    if valid > 0 {
                        out.push(String::from_utf8_lossy(&self.pending[..valid]).into_owned());
                        self.pending.drain(..valid);
                    }
                    if error.error_len().is_none() && self.pending.len() < 4 {
                        return out;
                    }
                    let take = error.error_len().unwrap_or(1).min(self.pending.len());
                    if take == 0 {
                        return out;
                    }
                    out.push("\u{fffd}".to_owned());
                    self.pending.drain(..take);
                }
            }
        }
    }

    fn finish(&mut self) -> Vec<String> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        vec![text]
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio_util::sync::CancellationToken;

    use super::{Decoder, Finished, Spec, Stream, run};

    #[test]
    fn a_multi_byte_character_split_across_chunks_stays_whole() {
        let mut decoder = Decoder::default();
        let text = "héllo ✓";
        let bytes = text.as_bytes();
        let mut out = String::new();
        for chunk in bytes.chunks(2) {
            for part in decoder.push(chunk) {
                out.push_str(&part);
            }
        }
        for part in decoder.finish() {
            out.push_str(&part);
        }
        assert_eq!(out, text);
    }

    #[test]
    fn an_invalid_byte_becomes_a_replacement_character() {
        let mut decoder = Decoder::default();
        let out = decoder.push(b"a\xffb");
        assert_eq!(out.concat(), "a\u{fffd}b");
    }

    #[tokio::test]
    async fn pre_cancelled_commands_never_spawn() {
        let spec = Spec::new(
            "missing-program-bh-test",
            std::env::temp_dir(),
            Duration::ZERO,
        );
        let cancel = CancellationToken::new();
        cancel.cancel();
        let (status, _) = run(&spec, &cancel, |_, _| {}, None).await.unwrap();
        assert_eq!(status, Finished::Cancelled);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn closed_pipes_do_not_hide_a_timeout() {
        let mut spec = Spec::new("sh", std::env::temp_dir(), Duration::from_millis(200));
        spec.args = vec!["-c".into(), "exec 1>&- 2>&-; exec sleep 10".into()];
        let (status, _) = run(&spec, &CancellationToken::new(), |_, _| {}, None)
            .await
            .unwrap();
        assert_eq!(status, Finished::TimedOut);
    }

    #[cfg(windows)]
    fn script(body: &str) -> Spec {
        let mut spec = Spec::new("powershell", std::env::temp_dir(), Duration::from_secs(20));
        spec.args = vec![
            "-NoProfile".to_owned(),
            "-NonInteractive".to_owned(),
            "-Command".to_owned(),
            body.to_owned(),
        ];
        spec
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn the_output_of_a_running_command_reaches_the_sink() {
        let mut seen = Vec::new();
        let (finished, output) = run(
            &script("Write-Output 'one'; Write-Output 'two'"),
            &CancellationToken::new(),
            |stream, text| {
                assert_eq!(stream, Stream::Stdout);
                seen.push(text.to_owned());
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(finished, Finished::Exited);
        assert_eq!(output.code, Some(0));
        let all = seen.concat();
        assert!(all.contains("one"), "{all}");
        assert!(all.contains("two"), "{all}");
        assert!(output.stdout_bytes > 0);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_program_installed_as_a_cmd_shim_starts() {
        if !crate::which("npm") {
            return;
        }
        let mut spec = Spec::new("npm", std::env::temp_dir(), Duration::from_secs(60));
        spec.args = vec!["--version".to_owned()];
        let mut seen = String::new();
        let (finished, output) = run(
            &spec,
            &CancellationToken::new(),
            |_, text| seen.push_str(text),
            None,
        )
        .await
        .unwrap();
        assert_eq!(finished, Finished::Exited);
        assert_eq!(output.code, Some(0), "{seen}");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn stderr_keeps_its_own_stream() {
        let mut errors = String::new();
        let (finished, output) = run(
            &script("[Console]::Error.WriteLine('bad thing')"),
            &CancellationToken::new(),
            |stream, text| {
                if stream == Stream::Stderr {
                    errors.push_str(text);
                }
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(finished, Finished::Exited);
        assert!(errors.contains("bad thing"), "{errors}");
        assert!(output.stderr_bytes > 0);
        assert_eq!(output.stdout_bytes, 0);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_long_output_keeps_its_end_and_is_reported_as_truncated() {
        let mut spec = script("Write-Output ('x' * 400000); Write-Output 'the end'");
        spec.limit = 16;
        let mut emitted = String::new();
        let (finished, output) = run(
            &spec,
            &CancellationToken::new(),
            |_, text| {
                emitted.push_str(text);
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(finished, Finished::Exited);
        assert!(output.truncated);
        assert!(
            emitted.len() <= super::TAIL_LIMIT + 200,
            "{}",
            emitted.len()
        );
        assert!(emitted.contains("bytes omitted from the middle"));
        assert!(emitted.trim_end().ends_with("the end"));
        assert!(output.stdout_bytes > 16);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_command_that_runs_past_its_deadline_is_stopped() {
        let mut spec = script("Start-Sleep -Seconds 30");
        spec.deadline = Duration::from_millis(300);
        let (finished, _) = run(&spec, &CancellationToken::new(), |_, _| {}, None)
            .await
            .unwrap();
        assert_eq!(finished, Finished::TimedOut);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn cancelling_the_turn_stops_the_command() {
        let cancel = CancellationToken::new();
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            stopper.cancel();
        });
        let mut spec = script("Start-Sleep -Seconds 30");
        spec.deadline = Duration::from_secs(30);
        let (finished, _) = run(&spec, &cancel, |_, _| {}, None).await.unwrap();
        assert_eq!(finished, Finished::Cancelled);
    }
}
