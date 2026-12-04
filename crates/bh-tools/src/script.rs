use std::{path::PathBuf, sync::OnceLock, time::Duration};

use serde_json::Value;

use crate::{ToolContext, guard::ToolError, number_arg, string_arg};

const MAX_CODE_BYTES: usize = 200 * 1024;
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
    let mut command = tokio::process::Command::new("node");
    bh_process::quiet(&mut command);
    if let Some(prelude) = prelude() {
        command.arg("--require").arg(prelude);
    }
    command
        .arg("-e")
        .arg(&code)
        .current_dir(context.root)
        .env("NODE_NO_WARNINGS", "1")
        .kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = command.spawn().map_err(|error| {
        failed(format!(
            "Node.js could not start: {error}. Install Node.js and make sure node is on PATH."
        ))
    })?;
    let output = match tokio::time::timeout(
        Duration::from_millis(timeout),
        child.wait_with_output(),
    )
    .await
    {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => return Err(failed(format!("the script could not finish: {error}"))),
        Err(_) => {
            return Err(failed(format!("the script was stopped after {timeout} ms")));
        }
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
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
    if output.status.success() {
        Ok(text)
    } else {
        Err(failed(format!(
            "the script exited with {}.\n{text}",
            output
                .status
                .code()
                .map_or_else(|| "a signal".to_owned(), |code| code.to_string())
        )))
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
        let nested = super::run(
            &context,
            &serde_json::json!({
                "code": "const cp = require('child_process'); const r = cp.spawnSync(process.execPath, ['-e', 'console.log(42)'], { encoding: 'utf8' }); console.log(r.stdout.trim());"
            }),
        )
        .await
        .unwrap();
        assert!(nested.contains("42"), "{nested}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
