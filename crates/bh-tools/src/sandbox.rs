use std::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

#[cfg(windows)]
mod windows {
    use std::{
        path::{Path, PathBuf},
        process::Stdio,
        sync::atomic::{AtomicU64, Ordering},
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    use bh_types::ErrorCode;
    use tokio::{
        io::AsyncReadExt,
        process::Command,
        time::{Instant, sleep},
    };
    use tokio_util::sync::CancellationToken;

    use crate::{
        guard::ToolError,
        supervise::{Finished, Output, Spec, kill_tree},
    };

    const RESTRICTED_LEVEL: &str = "/trustlevel:0x20000";
    const TIMEOUT_MARK: &str = "timeout";
    const GRACE: Duration = Duration::from_secs(20);

    static SEQUENCE: AtomicU64 = AtomicU64::new(0);

    #[allow(clippy::too_many_lines)]
    pub async fn run(
        spec: &Spec,
        cancel: &CancellationToken,
        ready: &mut Option<tokio::sync::oneshot::Sender<()>>,
    ) -> Result<(Finished, Output, String), ToolError> {
        let started = Instant::now();
        let folder = std::env::temp_dir().join("BarryHarness").join("sandbox");
        std::fs::create_dir_all(&folder).map_err(|error| {
            ToolError::new(
                ErrorCode::ToolFailed,
                format!("the sandbox folder cannot be created: {error}"),
            )
        })?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |value| value.as_nanos());
        let stem = format!(
            "s{}-{}-{stamp}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let script = folder.join(format!("{stem}.ps1"));
        let stdout = folder.join(format!("{stem}.out"));
        let stderr = folder.join(format!("{stem}.err"));
        let code = folder.join(format!("{stem}.code"));
        let files = [script.clone(), stdout.clone(), stderr.clone(), code.clone()];
        let deadline = if spec.deadline.is_zero() {
            Duration::from_hours(24)
        } else {
            spec.deadline
        };
        let mut bytes = vec![0xEF_u8, 0xBB, 0xBF];
        bytes.extend(script_body(spec, &script, &stdout, &stderr, &code, deadline).as_bytes());
        std::fs::write(&script, bytes).map_err(|error| {
            ToolError::new(
                ErrorCode::ToolFailed,
                format!("the sandbox script cannot be written: {error}"),
            )
        })?;

        let line = runas_command(&script);
        let mut command = Command::new("runas");
        bh_process::quiet(&mut command);
        bh_process::attribute_commits(&mut command);
        let child = command
            .arg(RESTRICTED_LEVEL)
            .arg(&line)
            .current_dir(&spec.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(error) => {
                cleanup(&files);
                return Err(ToolError::new(
                    ErrorCode::ToolFailed,
                    format!("the restricted command could not start: {error}"),
                ));
            }
        };
        let mut waited = Box::pin(sleep(deadline));
        let refused = tokio::select! {
            biased;
            () = cancel.cancelled() => Some(Finished::Cancelled),
            () = &mut waited => Some(Finished::TimedOut),
            status = child.wait() => {
                let mut text = String::new();
                if let Some(pipe) = child.stderr.take() {
                    let mut buffer = Vec::new();
                    let _ = pipe.take(4096).read_to_end(&mut buffer).await;
                    text = String::from_utf8_lossy(&buffer).trim().to_owned();
                }
                if !status.is_ok_and(|value| value.success()) || !text.is_empty() {
                    cleanup(&files);
                    return Err(ToolError::new(
                        ErrorCode::ToolFailed,
                        format!("the restricted command was refused: {text}"),
                    ));
                }
                None
            }
        };
        if let Some(finished) = refused {
            kill_tree(&mut child).await;
            let _ = child.wait().await;
            cleanup(&files);
            return Ok((finished, empty(started), String::new()));
        }

        if let Some(ready) = ready.take() {
            ready.send(()).ok();
        }
        let left = deadline.saturating_sub(started.elapsed()) + GRACE;
        let mut give_up = Box::pin(sleep(left));
        let reported = |path: &Path| -> Option<String> {
            let text = std::fs::read_to_string(path).ok()?;
            let text = text.trim().to_owned();
            if text == TIMEOUT_MARK || text.parse::<i32>().is_ok() {
                Some(text)
            } else {
                None
            }
        };
        let finished = loop {
            if reported(&code).is_some() {
                break Finished::Exited;
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => break Finished::Cancelled,
                () = &mut give_up => break Finished::TimedOut,
                () = sleep(Duration::from_millis(40)) => {}
            }
        };
        let text = std::fs::read_to_string(&code).unwrap_or_default();
        let exit = text.trim().parse::<i32>().ok();
        let timed_out = text.trim() == TIMEOUT_MARK;
        let (out_bytes, out_cut) = read_limited(&stdout, spec.limit);
        let (err_bytes, err_cut) =
            read_limited(&stderr, spec.limit.saturating_sub(out_bytes.len()));
        cleanup(&files);
        let mut body = decode(&out_bytes);
        body.push_str(&decode(&err_bytes));
        let finished = if finished == Finished::Exited && timed_out {
            Finished::TimedOut
        } else {
            finished
        };
        let output = Output {
            code: exit,
            duration: started.elapsed(),
            stdout_bytes: (out_bytes.len() + usize::from(out_cut)) as u64,
            stderr_bytes: (err_bytes.len() + usize::from(err_cut)) as u64,
            truncated: out_cut || err_cut,
        };
        Ok((finished, output, body))
    }

    fn empty(started: Instant) -> Output {
        Output {
            code: None,
            duration: started.elapsed(),
            stdout_bytes: 0,
            stderr_bytes: 0,
            truncated: false,
        }
    }

    fn cleanup(paths: &[PathBuf]) {
        for path in paths {
            let _ = std::fs::remove_file(path);
        }
    }

    fn read_limited(path: &Path, limit: usize) -> (Vec<u8>, bool) {
        let Ok(bytes) = std::fs::read(path) else {
            return (Vec::new(), false);
        };
        let cut = bytes.len() > limit;
        (bytes[..bytes.len().min(limit)].to_vec(), cut)
    }

    fn decode(bytes: &[u8]) -> String {
        if bytes.starts_with(&[0xFF, 0xFE]) {
            let mut units: Vec<u16> = Vec::with_capacity((bytes.len() - 2) / 2);
            let mut index = 2;
            while index + 1 < bytes.len() {
                units.push(u16::from_le_bytes([bytes[index], bytes[index + 1]]));
                index += 2;
            }
            return String::from_utf16_lossy(&units);
        }
        let text = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        String::from_utf8_lossy(text).into_owned()
    }

    fn ps_quote(value: &str) -> String {
        format!("'{}'", value.replace('\'', "''"))
    }

    fn push_arg(out: &mut String, arg: &str) {
        let needs = arg.is_empty()
            || arg
                .chars()
                .any(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{0b}' | '"'));
        if !needs {
            out.push_str(arg);
            return;
        }
        out.push('"');
        let mut slashes = 0_usize;
        for ch in arg.chars() {
            match ch {
                '\\' => slashes += 1,
                '"' => {
                    for _ in 0..=slashes {
                        out.push('\\');
                    }
                    slashes = 0;
                    out.push('"');
                }
                _ => {
                    for _ in 0..slashes {
                        out.push('\\');
                    }
                    slashes = 0;
                    out.push(ch);
                }
            }
        }
        for _ in 0..slashes * 2 {
            out.push('\\');
        }
        out.push('"');
    }

    fn argument_line(args: &[String]) -> String {
        let mut line = String::new();
        for (index, arg) in args.iter().enumerate() {
            if index > 0 {
                line.push(' ');
            }
            push_arg(&mut line, arg);
        }
        line
    }

    fn script_body(
        spec: &Spec,
        script: &Path,
        stdout: &Path,
        stderr: &Path,
        code: &Path,
        wait: Duration,
    ) -> String {
        let list = if spec.args.is_empty() {
            String::new()
        } else {
            format!(" -ArgumentList {}", ps_quote(&argument_line(&spec.args)))
        };
        let out = ps_quote(&stdout.to_string_lossy());
        let err = ps_quote(&stderr.to_string_lossy());
        let exit = ps_quote(&code.to_string_lossy());
        let millis = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX);
        format!(
            "$ErrorActionPreference = 'Stop'\r\n\
             try {{\r\n\
             $p = Start-Process -FilePath {program} -WorkingDirectory {cwd}{list} -NoNewWindow -PassThru -RedirectStandardOutput {out} -RedirectStandardError {err}\r\n\
             $null = $p.Handle\r\n\
             $limit = [DateTime]::UtcNow.AddMilliseconds({millis})\r\n\
             $exit = $null\r\n\
             while ($null -eq $exit) {{\r\n\
             if ($p.WaitForExit(200)) {{ $exit = [string]$p.ExitCode }}\r\n\
             elseif (-not [IO.File]::Exists({script})) {{ & taskkill /PID $p.Id /T /F | Out-Null; $null = $p.WaitForExit(5000); Remove-Item -LiteralPath {out}, {err} -ErrorAction SilentlyContinue; exit }}\r\n\
             elseif ([DateTime]::UtcNow -ge $limit) {{ & taskkill /PID $p.Id /T /F | Out-Null; $exit = '{mark}' }}\r\n\
             }}\r\n\
             }} catch {{\r\n\
             [IO.File]::WriteAllText({err}, [string]$_)\r\n\
             $exit = '1'\r\n\
             }}\r\n\
             [IO.File]::WriteAllText({exit}, [string]$exit)\r\n",
            program = ps_quote(&spec.program),
            cwd = ps_quote(&spec.cwd.to_string_lossy()),
            script = ps_quote(&script.to_string_lossy()),
            mark = TIMEOUT_MARK,
        )
    }

    fn runas_command(script: &Path) -> String {
        let path = script.to_string_lossy();
        let quoted = if path.contains(' ') {
            format!("\\\"{path}\\\"")
        } else {
            format!("\"{path}\"")
        };
        format!(
            "powershell -NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File {quoted}"
        )
    }

    #[cfg(test)]
    mod tests {
        use std::{
            path::{Path, PathBuf},
            time::Duration,
        };

        use super::{argument_line, decode, runas_command, script_body};
        use crate::supervise::Spec;

        fn spec(program: &str, args: &[&str]) -> Spec {
            Spec {
                program: program.to_owned(),
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                cwd: PathBuf::from("C:\\work\\it's here"),
                deadline: Duration::from_secs(5),
                limit: 1024,
                env: Vec::new(),
            }
        }

        #[test]
        fn arguments_are_quoted_the_way_windows_expects() {
            let args = vec![
                "-NoProfile".to_owned(),
                "say \"hi\"".to_owned(),
                "C:\\dir with space\\".to_owned(),
                String::new(),
            ];
            assert_eq!(
                argument_line(&args),
                "-NoProfile \"say \\\"hi\\\"\" \"C:\\dir with space\\\\\" \"\""
            );
        }

        #[test]
        fn a_script_quotes_paths_and_lists_the_arguments() {
            let spec = spec("pwsh", &["-Command", "Write-Output 'it''s'"]);
            let body = script_body(
                &spec,
                Path::new("C:\\t\\a.ps1"),
                Path::new("C:\\t\\a.out"),
                Path::new("C:\\t\\a.err"),
                Path::new("C:\\t\\a.code"),
                Duration::from_millis(4500),
            );
            assert!(body.contains("-FilePath 'pwsh'"));
            assert!(body.contains("-WorkingDirectory 'C:\\work\\it''s here'"));
            assert!(body.contains("-ArgumentList '-Command \"Write-Output ''it''''s''\"'"));
            assert!(body.contains("-RedirectStandardOutput 'C:\\t\\a.out'"));
            assert!(body.contains("-RedirectStandardError 'C:\\t\\a.err'"));
            assert!(body.contains("AddMilliseconds(4500)"));
            assert!(body.contains("-not [IO.File]::Exists('C:\\t\\a.ps1')"));
            assert!(body.contains("$null = $p.Handle"));
            assert!(body.contains("$exit = 'timeout'"));
            assert!(body.contains("[IO.File]::WriteAllText('C:\\t\\a.code', [string]$exit)"));
        }

        #[test]
        fn a_program_without_arguments_leaves_the_list_out() {
            let body = script_body(
                &spec("cmd", &[]),
                Path::new("C:\\t\\a.ps1"),
                Path::new("C:\\t\\a.out"),
                Path::new("C:\\t\\a.err"),
                Path::new("C:\\t\\a.code"),
                Duration::from_secs(1),
            );
            assert!(!body.contains("-ArgumentList"));
        }

        #[test]
        fn a_path_with_spaces_is_escaped_for_runas() {
            let line = runas_command(Path::new("C:\\my folder\\s.ps1"));
            assert!(line.ends_with("-File \\\"C:\\my folder\\s.ps1\\\""));
            let plain = runas_command(Path::new("C:\\t\\s.ps1"));
            assert!(plain.ends_with("-File \"C:\\t\\s.ps1\""));
        }

        #[test]
        fn output_text_is_read_as_utf8_or_utf16() {
            assert_eq!(decode(b"\xEF\xBB\xBFhello"), "hello");
            let mut wide = vec![0xFF, 0xFE];
            for unit in "hi".encode_utf16() {
                wide.extend_from_slice(&unit.to_le_bytes());
            }
            assert_eq!(decode(&wide), "hi");
            assert_eq!(decode(b"plain"), "plain");
        }

        #[cfg(windows)]
        fn folder(name: &str) -> PathBuf {
            let folder =
                std::env::temp_dir().join(format!("bh-sandbox-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&folder).unwrap();
            folder
        }

        #[cfg(windows)]
        #[tokio::test]
        #[ignore = "the restricted launch needs an interactive Windows session"]
        async fn a_restricted_command_runs_and_reports_its_output_and_exit_code() {
            let folder = folder("ok");
            let spec = Spec {
                program: "cmd".to_owned(),
                args: vec![
                    "/C".to_owned(),
                    "echo sandbox works & echo oops 1>&2".to_owned(),
                ],
                cwd: folder.clone(),
                deadline: Duration::from_secs(60),
                limit: 4096,
                env: Vec::new(),
            };
            let (finished, output, text) = super::run(
                &spec,
                &tokio_util::sync::CancellationToken::new(),
                &mut None,
            )
            .await
            .unwrap();
            assert_eq!(finished, crate::supervise::Finished::Exited);
            assert_eq!(output.code, Some(0));
            assert!(text.contains("sandbox works"), "{text:?}");
            assert!(text.contains("oops"), "{text:?}");
            std::fs::remove_dir_all(&folder).ok();
        }

        #[cfg(windows)]
        #[tokio::test]
        #[ignore = "the restricted launch needs an interactive Windows session"]
        async fn a_failing_restricted_command_keeps_its_exit_code() {
            let folder = folder("fail");
            let spec = Spec {
                program: "cmd".to_owned(),
                args: vec!["/C".to_owned(), "exit 7".to_owned()],
                cwd: folder.clone(),
                deadline: Duration::from_secs(60),
                limit: 4096,
                env: Vec::new(),
            };
            let (_, output, _) = super::run(
                &spec,
                &tokio_util::sync::CancellationToken::new(),
                &mut None,
            )
            .await
            .unwrap();
            assert_eq!(output.code, Some(7));
            std::fs::remove_dir_all(&folder).ok();
        }

        #[cfg(windows)]
        #[tokio::test]
        #[ignore = "the restricted launch needs an interactive Windows session"]
        async fn a_restricted_command_that_runs_too_long_is_stopped() {
            let folder = folder("slow");
            let spec = Spec {
                program: "cmd".to_owned(),
                args: vec!["/C".to_owned(), "ping -n 20 127.0.0.1 > nul".to_owned()],
                cwd: folder.clone(),
                deadline: Duration::from_secs(2),
                limit: 4096,
                env: Vec::new(),
            };
            let (finished, _, _) = super::run(
                &spec,
                &tokio_util::sync::CancellationToken::new(),
                &mut None,
            )
            .await
            .unwrap();
            assert_eq!(finished, crate::supervise::Finished::TimedOut);
            std::fs::remove_dir_all(&folder).ok();
        }

        #[cfg(windows)]
        #[tokio::test]
        #[ignore = "the restricted launch needs an interactive Windows session"]
        async fn cancelling_a_restricted_command_stops_its_process_tree() {
            let folder = folder("cancel");
            let beat = folder.join("beat.txt");
            let spec = Spec {
                program: "cmd".to_owned(),
                args: vec![
                    "/C".to_owned(),
                    "for /L %i in (1,1,60) do @(echo %i>>beat.txt & ping -n 2 127.0.0.1 >nul)"
                        .to_owned(),
                ],
                cwd: folder.clone(),
                deadline: Duration::from_secs(60),
                limit: 4096,
                env: Vec::new(),
            };
            let cancel = tokio_util::sync::CancellationToken::new();
            let stop = cancel.clone();
            let started = beat.clone();
            let watch = tokio::spawn(async move {
                for _ in 0..200 {
                    if started.exists() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                stop.cancel();
            });
            let (finished, _, _) = super::run(&spec, &cancel, &mut None).await.unwrap();
            watch.await.unwrap();
            assert_eq!(finished, crate::supervise::Finished::Cancelled);
            tokio::time::sleep(Duration::from_secs(3)).await;
            let settled = std::fs::read(&beat).unwrap();
            assert_ne!(settled, b"");
            tokio::time::sleep(Duration::from_secs(4)).await;
            assert_eq!(std::fs::read(&beat).unwrap(), settled);
            std::fs::remove_dir_all(&folder).ok();
        }

        #[cfg(windows)]
        #[tokio::test]
        async fn a_program_that_does_not_exist_reports_a_failed_exit() {
            let folder = folder("missing");
            let spec = Spec {
                program: "definitely-not-a-real-program".to_owned(),
                args: Vec::new(),
                cwd: folder.clone(),
                deadline: Duration::from_secs(60),
                limit: 4096,
                env: Vec::new(),
            };
            let (finished, output, text) = super::run(
                &spec,
                &tokio_util::sync::CancellationToken::new(),
                &mut None,
            )
            .await
            .unwrap();
            assert_eq!(finished, crate::supervise::Finished::Exited);
            assert_eq!(output.code, Some(1));
            assert!(
                !text.trim().is_empty(),
                "the failure reason should be shown"
            );
            std::fs::remove_dir_all(&folder).ok();
        }
    }
}

#[cfg(windows)]
pub(crate) use windows::run as run_restricted;

#[allow(clippy::unused_async)]
pub async fn run(
    spec: &crate::supervise::Spec,
    cancel: &tokio_util::sync::CancellationToken,
    ready: &mut Option<tokio::sync::oneshot::Sender<()>>,
) -> Result<(crate::supervise::Finished, crate::supervise::Output, String), crate::guard::ToolError>
{
    #[cfg(windows)]
    {
        run_restricted(spec, cancel, ready).await
    }
    #[cfg(not(windows))]
    {
        let _ = (spec, cancel, ready);
        Err(crate::guard::ToolError::new(
            bh_types::ErrorCode::ToolFailed,
            "the command sandbox is only available on Windows",
        ))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_sandbox_is_off_until_it_is_turned_on() {
        assert!(!super::enabled());
    }

    #[cfg(not(windows))]
    #[test]
    fn other_systems_report_that_the_sandbox_is_missing() {
        let spec = crate::supervise::Spec::new(
            "sh",
            std::env::temp_dir(),
            std::time::Duration::from_secs(1),
        );
        let result = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(super::run(
                &spec,
                &tokio_util::sync::CancellationToken::new(),
                &mut None,
            ));
        assert!(result.is_err());
    }
}
