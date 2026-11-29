use std::{process::Stdio, time::Duration};

use bh_types::ErrorCode;
use serde_json::Value;
use tokio::process::Command;

use crate::{ToolContext, guard::ToolError, number_arg, string_arg};

const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MAX_TIMEOUT_MS: u64 = 600_000;
const MAX_OUTPUT_CHARS: usize = 30_000;

pub async fn run(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let command = string_arg(args, "command")?;
    let timeout = number_arg(args, "timeout_ms")?
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(1_000, MAX_TIMEOUT_MS);
    let child = Command::new("powershell")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(&command)
        .current_dir(context.root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            ToolError::new(
                ErrorCode::ToolFailed,
                format!("the command could not start: {error}"),
            )
        })?;
    let outcome = tokio::select! {
        () = context.cancel.cancelled() => {
            return Err(ToolError::new(ErrorCode::Cancelled, "the command was stopped"));
        }
        result = tokio::time::timeout(Duration::from_millis(timeout), child.wait_with_output()) => result,
    };
    let output = match outcome {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            return Err(ToolError::new(
                ErrorCode::ToolFailed,
                format!("the command failed: {error}"),
            ));
        }
        Err(_) => {
            return Err(ToolError::new(
                ErrorCode::ToolTimeout,
                format!("the command ran longer than {timeout} ms and was stopped"),
            ));
        }
    };
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    let text = truncate(&text);
    let code = output.status.code().unwrap_or(-1);
    if output.status.success() {
        Ok(if text.trim().is_empty() {
            format!("exit {code}, no output")
        } else {
            format!("exit {code}\n{text}")
        })
    } else {
        Err(ToolError::new(
            ErrorCode::ToolFailed,
            format!("exit {code}\n{text}"),
        ))
    }
}

fn truncate(text: &str) -> String {
    if text.chars().count() <= MAX_OUTPUT_CHARS {
        return text.to_owned();
    }
    let kept: String = text.chars().take(MAX_OUTPUT_CHARS).collect();
    format!("{kept}\n[output truncated at {MAX_OUTPUT_CHARS} characters]")
}
