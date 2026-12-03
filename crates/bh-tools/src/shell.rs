use std::time::Duration;

use bh_types::ErrorCode;
use serde_json::Value;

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
                #[cfg(windows)]
                {
                    (
                        "pwsh",
                        &[
                            "-NoProfile",
                            "-NonInteractive",
                            "-WindowStyle",
                            "Hidden",
                            "-Command",
                        ],
                    )
                }
                #[cfg(not(windows))]
                {
                    ("pwsh", &["-NoProfile", "-NonInteractive", "-Command"])
                }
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

    pub fn program_and_args(self, command: &str) -> (String, Vec<String>) {
        let mut args: Vec<String> = self
            .command()
            .1
            .iter()
            .map(|value| (*value).to_owned())
            .collect();
        args.push(command.to_owned());
        (self.program().to_owned(), args)
    }

    pub fn spawn_args(self, command: &str) -> Result<(String, Vec<String>), ToolError> {
        let (program, args) = self.program_and_args(command);
        crate::elevation::wrap(program, args)
    }

    fn program(self) -> &'static str {
        match self {
            Self::PowerShell => "powershell",
            Self::Pwsh | Self::Auto => "pwsh",
            Self::Cmd => "cmd",
            Self::Bash => "bash",
        }
    }
}

pub async fn run(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let command = string_arg(args, "command")?;
    if let Some(message) =
        crate::shell_reads::refusal(&command, context.root, context.shell.resolve())
    {
        return Err(ToolError::new(ErrorCode::ToolInvalidInput, message));
    }
    let timeout = number_arg(args, "timeout_ms")?
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(1_000, MAX_TIMEOUT_MS);
    let shell = context.shell.resolve();
    let (program, args) = shell.spawn_args(&command)?;
    let mut spec = crate::supervise::Spec::new(
        program,
        context.root.to_path_buf(),
        Duration::from_millis(timeout),
    );
    spec.args = args;
    let sink = context.output;
    let mut collected = String::new();
    let (finished, output) = crate::supervise::run(&spec, &context.cancel, |stream, text| {
        if let Some(sink) = sink {
            sink.output(stream, text);
        }
        if collected.chars().count() < MAX_OUTPUT_CHARS {
            collected.push_str(text);
        }
    })
    .await?;
    if let Some(sink) = sink {
        sink.exit(output.code, output.duration, output.truncated);
    }
    let mut text = truncate(&collected);
    if output.truncated {
        text.push_str("\n[the rest of the output was not kept]");
    }
    match finished {
        crate::supervise::Finished::Cancelled => {
            return Err(ToolError::new(
                ErrorCode::Cancelled,
                format!("the command was stopped\n{text}"),
            ));
        }
        crate::supervise::Finished::TimedOut => {
            return Err(ToolError::new(
                ErrorCode::ToolTimeout,
                format!("the command ran longer than {timeout} ms and was stopped\n{text}"),
            ));
        }
        crate::supervise::Finished::Exited => {}
    }
    let code = output.code.unwrap_or(-1);
    if output.code == Some(0) {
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
        #[cfg(windows)]
        assert!(Shell::Pwsh.command().1.contains(&"Hidden"));
    }
}
