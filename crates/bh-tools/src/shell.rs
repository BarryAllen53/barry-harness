use std::{process::Stdio, time::Duration};

use bh_types::ErrorCode;
use serde_json::Value;
use tokio::process::Command;

use crate::{ToolContext, guard::ToolError, number_arg, string_arg};

const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MAX_TIMEOUT_MS: u64 = 600_000;
const MAX_OUTPUT_CHARS: usize = 30_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    Auto,
    PowerShell,
    Pwsh,
    Cmd,
    Bash,
}

impl Shell {
    pub fn parse(value: &str) -> Self {
        match value {
            "powershell" => Self::PowerShell,
            "pwsh" => Self::Pwsh,
            "cmd" => Self::Cmd,
            "bash" => Self::Bash,
            _ => Self::Auto,
        }
    }

    pub fn command(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::PowerShell | Self::Pwsh | Self::Auto => {
                ("pwsh", &["-NoProfile", "-NonInteractive", "-Command"])
            }
            Self::Cmd => ("cmd", &["/C"]),
            Self::Bash => ("bash", &["-lc"]),
        }
    }

    #[must_use]
    pub fn resolve(self) -> Self {
        if self != Self::Auto {
            return self;
        }
        if crate::which("pwsh") {
            return Self::Pwsh;
        }
        if crate::which("powershell") {
            return Self::PowerShell;
        }
        if cfg!(windows) { Self::Cmd } else { Self::Bash }
    }

    fn program(self) -> &'static str {
        match self {
            Self::PowerShell => "powershell",
            Self::Pwsh | Self::Auto => "pwsh",
            Self::Cmd => "cmd",
            Self::Bash => "bash",
        }
    }

    fn with_command(self, command: &str) -> Command {
        let mut process = Command::new(self.program());
        match self {
            Self::PowerShell | Self::Pwsh | Self::Auto => {
                process
                    .arg("-NoProfile")
                    .arg("-NonInteractive")
                    .arg("-Command");
            }
            Self::Cmd => {
                process.arg("/C");
            }
            Self::Bash => {
                process.arg("-lc");
            }
        }
        process.arg(command);
        process
    }
}

pub async fn run(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let command = string_arg(args, "command")?;
    let timeout = number_arg(args, "timeout_ms")?
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(1_000, MAX_TIMEOUT_MS);
    let shell = context.shell.resolve();
    let child = shell
        .with_command(&command)
        .current_dir(context.root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            ToolError::new(
                ErrorCode::ToolFailed,
                format!(
                    "the command could not start in {}: {error}",
                    shell.program()
                ),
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

#[cfg(test)]
mod tests {
    use super::Shell;

    #[test]
    fn every_shell_parses_and_keeps_its_argv() {
        assert_eq!(Shell::parse("cmd"), Shell::Cmd);
        assert_eq!(Shell::parse("pwsh"), Shell::Pwsh);
        assert_eq!(Shell::parse("powershell"), Shell::PowerShell);
        assert_eq!(Shell::parse("bash"), Shell::Bash);
        assert_eq!(Shell::parse("nope"), Shell::Auto);
        assert_eq!(Shell::Cmd.command().0, "cmd");
        assert_eq!(Shell::Bash.command().1, ["-lc"]);
        assert_eq!(Shell::Pwsh.program(), "pwsh");
    }
}
