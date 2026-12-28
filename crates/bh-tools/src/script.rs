use std::{path::PathBuf, sync::OnceLock, time::Duration};

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use crate::{ToolContext, guard::ToolError, number_arg, string_arg};

const MAX_CODE_BYTES: usize = 200 * 1024;
const MAX_ARGUMENT_BYTES: usize = 16 * 1024;
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 120_000;

const PRELUDE: &str = r"(() => {
  try {
    const cp = require('node:child_process');
    const merge = (args) => {
      for (let i = args.length - 1; i >= 0; i -= 1) {
        const value = args[i];
        if (value && typeof value === 'object' && !Array.isArray(value)) {
          args[i] = Object.assign({}, value, { windowsHide: true });
          return;
        }
        if (typeof value === 'function') {
          continue;
        }
        break;
      }
      const at = typeof args[args.length - 1] === 'function' ? args.length - 1 : args.length;
      args.splice(at, 0, { windowsHide: true });
    };
    for (const name of ['spawn', 'exec', 'execFile', 'fork', 'spawnSync', 'execSync', 'execFileSync']) {
      const original = cp[name];
      if (typeof original !== 'function') continue;
      cp[name] = function (...args) {
        merge(args);
        return original.apply(this, args);
      };
    }
  } catch (error) {}
})();";

fn prelude() -> Option<&'static std::path::Path> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| {
        let directory = std::env::temp_dir().join("BarryHarness");
        std::fs::create_dir_all(&directory).ok()?;
        let path = directory.join("node-hide-windows.cjs");
        std::fs::write(&path, PRELUDE).ok()?;
        Some(path)
    })
    .as_deref()
}

pub async fn run(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let code = string_arg(args, "code")?;
    if code.len() > MAX_CODE_BYTES {
        return Err(invalid(format!(
            "code must be smaller than {} KB",
            MAX_CODE_BYTES / 1024
        )));
    }
    let timeout = number_arg(args, "timeout_ms")?
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(1_000, MAX_TIMEOUT_MS);
    let via_stdin = code.len() > MAX_ARGUMENT_BYTES;
    let mut command = tokio::process::Command::new("node");
    bh_process::quiet(&mut command);
    bh_process::attribute_commits(&mut command);
    if let Some(prelude) = prelude() {
        command.arg("--require").arg(prelude);
    }
    if via_stdin {
        command.arg("-").stdin(std::process::Stdio::piped());
    } else {
        command
            .arg("-e")
            .arg(&code)
            .stdin(std::process::Stdio::null());
    }
    command
        .current_dir(context.root)
        .env("NODE_NO_WARNINGS", "1")
        .kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        failed(format!(
            "Node.js could not start: {error}. Install Node.js and make sure node is on PATH."
        ))
    })?;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let finished = async {
        if via_stdin && let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(code.as_bytes()).await;
        }
        tokio::join!(
            capture(stdout_pipe, &mut stdout),
            capture(stderr_pipe, &mut stderr)
        );
        child.wait().await
    };
    let status = tokio::select! {
        () = context.cancel.cancelled() => {
            crate::supervise::kill_tree(&mut child).await;
            return Err(ToolError::new(
                bh_types::ErrorCode::Cancelled,
                "the script was cancelled",
            ));
        }
        result = tokio::time::timeout(Duration::from_millis(timeout), finished) => result,
    };
    if status.is_err() {
        crate::supervise::kill_tree(&mut child).await;
    }
    let stdout = String::from_utf8_lossy(&stdout);
    let stderr = String::from_utf8_lossy(&stderr);
    let mut text = String::new();
    if !stdout.trim().is_empty() {
        text.push_str("stdout:\n");
        text.push_str(stdout.trim_end());
        text.push('\n');
    }
    if !stderr.trim().is_empty() {
        text.push_str("stderr:\n");
        text.push_str(stderr.trim_end());
        text.push('\n');
    }
    if text.is_empty() {
        text.push_str("the script printed nothing\n");
    }
    let text = truncate(text);
    let status = status
        .map_err(|_| {
            ToolError::new(
                bh_types::ErrorCode::ToolTimeout,
                format!("the script was stopped after {timeout} ms\n{text}"),
            )
        })?
        .map_err(|error| failed(format!("the script could not finish: {error}")))?;
    if status.success() {
        Ok(text)
    } else {
        Err(failed(format!(
            "the script exited with {}.\n{text}",
            status
                .code()
                .map_or_else(|| "a signal".to_owned(), |code| code.to_string())
        )))
    }
}

async fn capture(pipe: Option<impl AsyncRead + Unpin>, bytes: &mut Vec<u8>) {
    if let Some(mut pipe) = pipe {
        let _ = (&mut pipe)
            .take(MAX_OUTPUT_BYTES as u64 + 1)
            .read_to_end(bytes)
            .await;
        let _ = tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await;
    }
}

fn truncate(mut text: String) -> String {
    if text.len() <= MAX_OUTPUT_BYTES {
        return text;
    }
    let mut cut = MAX_OUTPUT_BYTES;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text.truncate(cut);
    text.push_str("\n[output was cut]");
    text
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(bh_types::ErrorCode::ToolInvalidInput, message)
}

fn failed(message: impl Into<String>) -> ToolError {
    ToolError::new(bh_types::ErrorCode::ToolFailed, message)
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_output_is_cut_on_a_character_boundary() {
        let text = super::truncate("a".repeat(super::MAX_OUTPUT_BYTES + 10));
        assert!(text.ends_with("[output was cut]"));
        assert!(text.len() < super::MAX_OUTPUT_BYTES + 40);
    }

    #[tokio::test]
    #[ignore = "needs Node.js"]
    async fn node_runs_a_script() {
        let root = std::env::temp_dir().join(format!("bh-script-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let context = crate::ToolContext {
            session: "script",
            scope: "script",
            root: &root,
            shell: crate::Shell::Auto,
            cancel: tokio_util::sync::CancellationToken::new(),
            output: None,
        };
        let output = super::run(
            &context,
            &serde_json::json!({ "code": "console.log(2 + 2)" }),
        )
        .await
        .unwrap();
        assert!(output.contains('4'), "{output}");
        let timed = super::run(
            &context,
            &serde_json::json!({
                "code":"console.log('partial'); setTimeout(() => {}, 60000)", "timeout_ms": 1500
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(timed.code, bh_types::ErrorCode::ToolTimeout);
        assert!(timed.message.contains("partial") && timed.message.contains("1500 ms"));
        let nested = super::run(
            &context,
            &serde_json::json!({
                "code": "const cp = require('child_process'); const r = cp.spawnSync(process.execPath, ['-e', 'console.log(42)'], { encoding: 'utf8' }); console.log(r.stdout.trim());"
            }),
        )
        .await
        .unwrap();
        assert!(nested.contains("42"), "{nested}");
        let padding = "x".repeat(40 * 1024);
        let large = super::run(
            &context,
            &serde_json::json!({ "code": format!("const pad = '{padding}'; console.log(pad.length)") }),
        )
        .await
        .unwrap();
        assert!(large.contains("40960"), "{large}");
        let flood = super::run(
            &context,
            &serde_json::json!({ "code": "for (let i = 0; i < 200000; i++) console.log('line ' + i)" }),
        )
        .await;
        let flood = flood.unwrap();
        assert!(
            flood.len() < super::MAX_OUTPUT_BYTES + 200,
            "{}",
            flood.len()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    #[ignore = "needs Node.js"]
    async fn a_cancelled_turn_stops_the_script() {
        let root = std::env::temp_dir().join(format!("bh-script-cancel-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let cancel = tokio_util::sync::CancellationToken::new();
        let context = crate::ToolContext {
            session: "script",
            scope: "script",
            root: &root,
            shell: crate::Shell::Auto,
            cancel: cancel.clone(),
            output: None,
        };
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            stopper.cancel();
        });
        let started = std::time::Instant::now();
        let result = super::run(
            &context,
            &serde_json::json!({ "code": "setTimeout(() => {}, 60000)" }),
        )
        .await;
        assert!(result.is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        let _ = std::fs::remove_dir_all(&root);
    }
}
