use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, PoisonError},
    time::Duration,
};

use bh_types::ErrorCode;
use serde_json::Value;

use crate::{ToolContext, guard::ToolError, number_arg, string_arg};

const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MAX_TIMEOUT_MS: u64 = 600_000;
const CWD_MARKER: &str = "__BH_CWD__";

type ShellCwds = Mutex<HashMap<String, (PathBuf, PathBuf)>>;

fn cwds() -> &'static ShellCwds {
    static CWDS: OnceLock<ShellCwds> = OnceLock::new();
    CWDS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn working_directory(session: &str, root: &Path) -> PathBuf {
    let mut cwds = cwds().lock().unwrap_or_else(PoisonError::into_inner);
    match cwds.get(session) {
        Some((stored_root, cwd)) if stored_root == root && cwd.is_dir() => cwd.clone(),
        _ => {
            cwds.insert(session.to_owned(), (root.to_path_buf(), root.to_path_buf()));
            root.to_path_buf()
        }
    }
}

fn remember_directory(session: &str, root: &Path, text: &mut String) {
    let Some(marker) = text.rfind(CWD_MARKER) else {
        return;
    };
    let rest = &text[marker + CWD_MARKER.len()..];
    let end = rest.find(['\n', '\r']).unwrap_or(rest.len());
    let path = PathBuf::from(rest[..end].trim());
    let mut line_start = text[..marker].rfind('\n').map_or(0, |at| at + 1);
    if line_start > 0 && text.as_bytes()[line_start - 1] == b'\r' {
        line_start -= 1;
    }
    let mut line_end = marker + CWD_MARKER.len() + end;
    if text.as_bytes().get(line_end) == Some(&b'\r') {
        line_end += 1;
    }
    if text.as_bytes().get(line_end) == Some(&b'\n') {
        line_end += 1;
    }
    text.replace_range(line_start..line_end, "");
    if path.is_dir() {
        let mut cwds = cwds().lock().unwrap_or_else(PoisonError::into_inner);
        cwds.insert(session.to_owned(), (root.to_path_buf(), path));
    }
}

fn with_directory(shell: Shell, command: &str) -> String {
    match shell {
        Shell::Cmd => format!("{command} & echo {CWD_MARKER}%CD%"),
        Shell::Bash => format!("{command}; printf '\\n{CWD_MARKER}%s\\n' \"$PWD\""),
        Shell::PowerShell | Shell::Pwsh | Shell::Auto => {
            format!("{command}; Write-Output \"{CWD_MARKER}$((Get-Location).ProviderPath)\"")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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

    pub(crate) fn persistent_command(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::PowerShell => (
                "powershell",
                &["-NoProfile", "-NoLogo", "-NonInteractive", "-Command", "-"],
            ),
            Self::Pwsh | Self::Auto => (
                "pwsh",
                &["-NoProfile", "-NoLogo", "-NonInteractive", "-Command", "-"],
            ),
            Self::Cmd => ("cmd", &["/Q", "/D"]),
            Self::Bash => ("bash", &["--noprofile", "--norc"]),
        }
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
    if !crate::elevation::enabled() && !cfg!(test) {
        return crate::shell_session::run(
            context.session,
            context.root,
            shell,
            &command,
            Duration::from_millis(timeout),
            &context.cancel,
            context.output,
        )
        .await;
    }
    let cwd = working_directory(context.session, context.root);
    let command = with_directory(shell, &command);
    let (program, args) = shell.spawn_args(&command)?;
    let mut spec = crate::supervise::Spec::new(program, cwd, Duration::from_millis(timeout));
    spec.args = args;
    let sink = context.output;
    let mut collected = String::new();
    let (finished, output) = crate::supervise::run(
        &spec,
        &context.cancel,
        |stream, text| {
            if let Some(sink) = sink {
                sink.output(stream, text);
            }
            collected.push_str(text);
        },
        None,
    )
    .await?;
    remember_directory(context.session, context.root, &mut collected);
    if let Some(sink) = sink {
        sink.exit(output.code, output.duration, output.truncated);
    }
    let mut text = crate::truncate::middle(&collected);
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
