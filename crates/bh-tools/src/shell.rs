use std::{
    collections::HashMap,
    io::Write as _,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use bh_types::ErrorCode;
use serde_json::Value;

use crate::{ToolContext, guard::ToolError, number_arg, string_arg};

const DEFAULT_TIMEOUT_MS: u64 = 300_000;
const MAX_TIMEOUT_MS: u64 = 600_000;
const CWD_MARKER: &str = "__BH_CWD__";

type ShellCwds = Mutex<HashMap<String, (PathBuf, PathBuf)>>;

fn cwds() -> &'static ShellCwds {
    static CWDS: OnceLock<ShellCwds> = OnceLock::new();
    CWDS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn forget_directory(session: &str) {
    cwds()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(session);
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
        Shell::Cmd => command.to_owned(),
        Shell::Bash => format!(
            "{command}\n__bh_status=$?; printf '\\n{CWD_MARKER}%s\\n' \"$PWD\"; exit \"$__bh_status\""
        ),
        Shell::PowerShell | Shell::Pwsh | Shell::Auto => {
            format!(
                "try {{ [Console]::OutputEncoding = [Text.Encoding]::UTF8 }} catch {{}}\n$global:LASTEXITCODE = $null\n{command}\n$__bh_ok = $?\nWrite-Output \"{CWD_MARKER}$((Get-Location).ProviderPath)\"\nif (-not $__bh_ok) {{ if ($LASTEXITCODE -is [int] -and $LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}; exit 1 }}"
            )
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
    #[must_use]
    pub fn for_command(self, command: &str) -> Self {
        shell_for(self, command)
    }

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

    #[must_use]
    pub fn script_extension(self) -> &'static str {
        match self {
            Self::PowerShell | Self::Pwsh | Self::Auto => "ps1",
            Self::Cmd => "cmd",
            Self::Bash => "sh",
        }
    }

    pub fn write_script(self, command: &str, name: &str) -> Result<PathBuf, ToolError> {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(ToolError::new(
                ErrorCode::ToolInvalidInput,
                "invalid background script name",
            ));
        }
        let command = crate::attribution::shell_command(command)?;
        let directory = std::env::temp_dir().join("BarryHarness").join("scripts");
        std::fs::create_dir_all(&directory).map_err(|error| {
            ToolError::new(
                ErrorCode::ToolFailed,
                format!("the background script folder cannot be created: {error}"),
            )
        })?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |value| value.as_nanos());
        let path = directory.join(format!(
            "{name}-{}-{}-{}.{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed),
            stamp,
            self.script_extension()
        ));
        let body = match self {
            Self::PowerShell | Self::Pwsh | Self::Auto => format!(
                "\u{feff}try {{ [Console]::OutputEncoding = [Text.Encoding]::UTF8 }} catch {{}}\n$global:LASTEXITCODE = $null\n{command}\nif (-not $?) {{ if ($LASTEXITCODE -is [int] -and $LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}; exit 1 }}\n"
            ),
            Self::Cmd => format!("@echo off\r\nchcp 65001 >nul\r\n{command}\r\n"),
            Self::Bash => format!("#!/usr/bin/env bash\n{command}\n"),
        };
        std::fs::File::create_new(&path)
            .and_then(|mut file| {
                let result = file.write_all(body.as_bytes());
                if result.is_err() {
                    drop(file);
                    std::fs::remove_file(&path).ok();
                }
                result
            })
            .map_err(|error| {
                ToolError::new(
                    ErrorCode::ToolFailed,
                    format!("the background script cannot be written: {error}"),
                )
            })?;
        Ok(path)
    }

    pub fn script_spawn_args(self, path: &Path) -> Result<(String, Vec<String>), ToolError> {
        let (program, args) = self.script_program_args(path);
        crate::elevation::wrap(program, args)
    }

    #[must_use]
    pub fn script_program_args(self, path: &Path) -> (String, Vec<String>) {
        let path = path.to_string_lossy().into_owned();
        match self {
            Self::PowerShell => (
                "powershell".to_owned(),
                vec![
                    "-NoProfile".to_owned(),
                    "-NoLogo".to_owned(),
                    "-NonInteractive".to_owned(),
                    "-File".to_owned(),
                    path,
                ],
            ),
            Self::Pwsh | Self::Auto => (
                "pwsh".to_owned(),
                vec![
                    "-NoProfile".to_owned(),
                    "-NoLogo".to_owned(),
                    "-NonInteractive".to_owned(),
                    "-File".to_owned(),
                    path,
                ],
            ),
            Self::Cmd => ("cmd".to_owned(), vec!["/C".to_owned(), path]),
            Self::Bash => ("bash".to_owned(), vec![path]),
        }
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

const GRAPH_COMMANDS: [&str; 5] = ["query", "path", "explain", "affected", "god-nodes"];

pub(crate) fn anchor_graph(command: &str, cwd: &Path, root: &Path) -> String {
    let graph = |directory: &Path| directory.join("graphify-out").join("graph.json");
    if !command.contains("graphify") || command.contains("--graph") || graph(cwd).is_file() {
        return command.to_owned();
    }
    let Some(found) = cwd
        .ancestors()
        .take_while(|directory| directory.starts_with(root))
        .map(graph)
        .find(|candidate| candidate.is_file())
    else {
        return command.to_owned();
    };
    let flag = format!(" --graph \"{}\"", found.display());
    let mut out = String::with_capacity(command.len() + flag.len());
    let mut quote: Option<char> = None;
    let mut pending = false;
    let mut rest = command;
    while let Some(character) = rest.chars().next() {
        if quote.is_none()
            && !pending
            && let Some(after) = rest.strip_prefix("graphify ")
        {
            let word = after.trim_start();
            pending = GRAPH_COMMANDS.iter().any(|name| {
                word.strip_prefix(name)
                    .is_some_and(|tail| tail.is_empty() || tail.starts_with(char::is_whitespace))
            });
        }
        match quote {
            Some(open) if character == open => quote = None,
            None if character == '"' || character == '\'' => quote = Some(character),
            None if pending && matches!(character, '|' | ';' | '&' | '\n' | '\r') => {
                out.push_str(&flag);
                pending = false;
            }
            Some(_) | None => {}
        }
        out.push(character);
        rest = &rest[character.len_utf8()..];
    }
    if pending {
        out.push_str(&flag);
    }
    out
}

fn looks_posix(command: &str) -> bool {
    if command.contains("/dev/null") {
        return true;
    }
    command.lines().map(str::trim).any(|line| {
        line.starts_with("#!")
            || line == "fi"
            || line == "done"
            || line == "esac"
            || line.starts_with("if [")
            || line.starts_with("if !")
            || line.starts_with("export ")
            || line.starts_with("set -e")
            || (line.starts_with("for ") && line.contains("; do"))
            || (line.starts_with("while ") && line.contains("; do"))
            || line.contains("; then")
            || line.contains("<<'")
            || line.contains("<<EOF")
            || line.contains("<<-")
    })
}

fn bash_is_usable() -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    for directory in std::env::split_paths(&path) {
        let found = if cfg!(windows) {
            directory.join("bash.exe").is_file()
        } else {
            directory.join("bash").is_file()
        };
        if found {
            return !directory
                .to_string_lossy()
                .to_lowercase()
                .contains("system32");
        }
    }
    false
}

fn shell_for(configured: Shell, command: &str) -> Shell {
    let resolved = configured.resolve();
    if configured == Shell::Auto
        && resolved != Shell::Bash
        && looks_posix(command)
        && bash_is_usable()
    {
        Shell::Bash
    } else {
        resolved
    }
}

pub fn chosen_folder(root: &Path, args: &Value) -> Result<Option<PathBuf>, ToolError> {
    let Some(raw) = crate::optional_string(args, "folder")?.filter(|raw| !raw.trim().is_empty())
    else {
        return Ok(None);
    };
    let folder = crate::guard::resolve(root, &raw)?;
    if !folder.is_dir() {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("folder {raw} does not exist in this project"),
        ));
    }
    Ok(Some(folder))
}

fn in_folder(shell: Shell, folder: &Path, command: &str) -> Result<String, ToolError> {
    let place = folder.display().to_string();
    match shell {
        Shell::Cmd => {
            if place.contains('%') {
                return Err(ToolError::new(
                    ErrorCode::ToolInvalidInput,
                    "cmd cannot open a folder whose name holds a percent sign",
                ));
            }
            Ok(format!("cd /d \"{place}\" && {command}"))
        }
        Shell::Bash => Ok(format!(
            "cd '{}'\n{command}",
            place.replace('\\', "/").replace('\'', "'\\''")
        )),
        Shell::PowerShell | Shell::Pwsh | Shell::Auto => Ok(format!(
            "Set-Location -LiteralPath '{}'\n{command}",
            place.replace('\'', "''")
        )),
    }
}

pub async fn run(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let command = string_arg(args, "command")?;
    let command = crate::attribution::shell_command(&command)?;
    let shell = shell_for(context.shell, &command);
    let folder = chosen_folder(context.root, args)?;
    let cwd = working_directory(context.session, context.root);
    if let Some(message) =
        crate::shell_reads::refusal(&command, context.root, folder.as_deref(), shell)
    {
        return Err(ToolError::new(ErrorCode::ToolInvalidInput, message));
    }
    let asked = command.clone();
    let command = match &folder {
        Some(folder) => in_folder(shell, folder, &command)?,
        None => command.into_owned(),
    };
    let timeout = number_arg(args, "timeout_ms")?
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(1_000, MAX_TIMEOUT_MS);
    if matches!(shell, Shell::PowerShell | Shell::Pwsh)
        && let Some(sink) = context.output
    {
        sink.powershell_started(&asked);
    }
    if !crate::elevation::enabled() && !crate::sandbox::enabled() && !cfg!(test) {
        let result = crate::shell_session::run(
            context.session,
            context.root,
            shell,
            &command,
            Duration::from_millis(timeout),
            &context.cancel,
            context.output,
        )
        .await;
        return result.map(|text| bound_graphify(&command, &text));
    }
    let command = with_directory(shell, &anchor_graph(&command, &cwd, context.root));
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
    let text = bound_graphify(&command, &collected);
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

fn bound_graphify(command: &str, text: &str) -> String {
    let Some(limit) = graphify_budget(command) else {
        return text.to_owned();
    };
    if let Some(rest) = text.strip_prefix("exit 0\n") {
        let (bounded, _) = crate::truncate::json_or_text(rest, limit);
        format!("exit 0\n{bounded}")
    } else {
        crate::truncate::json_or_text(text, limit).0
    }
}

fn graphify_budget(command: &str) -> Option<usize> {
    if !command.to_lowercase().contains("graphify") {
        return None;
    }
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let mut budget = None;
    for (index, token) in tokens.iter().enumerate() {
        if let Some(value) = token.strip_prefix("--budget=") {
            budget = value.parse::<usize>().ok();
            break;
        }
        if *token == "--budget" {
            budget = tokens
                .get(index + 1)
                .and_then(|value| value.parse::<usize>().ok());
            break;
        }
    }
    budget.map(|value| {
        value
            .saturating_mul(4)
            .clamp(200, crate::truncate::MAX_CHARS)
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_graph_query_from_a_subfolder_finds_the_project_graph() {
        let root = std::env::temp_dir().join(format!("bh-anchor-{}", std::process::id()));
        let inner = root.join("nvgt").join("tests");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::create_dir_all(root.join("graphify-out")).unwrap();
        std::fs::write(root.join("graphify-out").join("graph.json"), "{}").unwrap();
        let anchored = anchor_graph("graphify query \"a b\" --budget 100 | more", &inner, &root);
        assert!(anchored.contains("--graph \""));
        assert!(anchored.ends_with("| more"));
        assert_eq!(
            anchor_graph("graphify query x --graph g.json", &inner, &root),
            "graphify query x --graph g.json"
        );
        assert_eq!(
            anchor_graph("graphify query x", &root, &root),
            "graphify query x"
        );
        assert_eq!(anchor_graph("cargo test", &inner, &root), "cargo test");
        assert!(anchor_graph("graphify query x", &inner, &root).ends_with('"'));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn bash_syntax_is_recognised_and_powershell_syntax_is_not() {
        assert!(looks_posix("if [ ! -f a ]; then\n  echo x\nfi"));
        assert!(looks_posix("cmd 2>/dev/null"));
        assert!(!looks_posix("Get-ChildItem -Force | Select-Object Name"));
        assert!(!looks_posix("cargo test --workspace"));
    }

    use super::{Shell, anchor_graph, bound_graphify, graphify_budget, looks_posix};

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

    #[cfg(windows)]
    #[tokio::test]
    async fn a_one_shot_powershell_command_keeps_non_ascii_output() {
        let root = std::env::temp_dir();
        let context = crate::ToolContext {
            session: "one-shot-unicode",
            scope: "one-shot-unicode",
            root: &root,
            shell: Shell::Auto,
            cancel: tokio_util::sync::CancellationToken::new(),
            output: None,
        };
        let text = super::run(
            &context,
            &serde_json::json!({ "command": "Write-Output 'çğışöü ÇĞİŞÖÜ'" }),
        )
        .await
        .unwrap();
        assert!(text.contains("çğışöü ÇĞİŞÖÜ"), "{text}");
    }

    #[test]
    fn a_background_script_keeps_quotes_and_windows_paths() {
        let command = r#"cd /d "D:\sources\project" && echo "ok""#;
        let path = Shell::Pwsh.write_script(command, "script-test").unwrap();
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.contains(command), "{body}");
        assert!(body.contains("OutputEncoding"), "{body}");
        let (program, args) = Shell::Pwsh.script_program_args(&path);
        assert_eq!(program, "pwsh");
        assert!(args.contains(&"-File".to_owned()));
        std::fs::remove_file(path).ok();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn powershell_reports_native_errors_in_both_shell_modes() {
        let shell = if crate::which("pwsh") {
            Shell::Pwsh
        } else {
            Shell::PowerShell
        };
        let command = "cmd /D /C exit 7";
        let script = shell.write_script(command, "native-error").unwrap();
        for (program, args) in [
            shell.script_program_args(&script),
            shell.program_and_args(&super::with_directory(shell, command)),
        ] {
            let mut spec = crate::supervise::Spec::new(
                program,
                std::env::temp_dir(),
                std::time::Duration::from_secs(30),
            );
            spec.args = args;
            let (_, result) = crate::supervise::run(
                &spec,
                &tokio_util::sync::CancellationToken::new(),
                |_, _| {},
                None,
            )
            .await
            .unwrap();
            assert_eq!(result.code, Some(7));
        }
        std::fs::remove_file(script).unwrap();
    }

    #[test]
    fn a_graphify_budget_caps_json_queries_into_a_valid_preview() {
        assert_eq!(
            graphify_budget("graphify query x --budget 1500"),
            Some(6000)
        );
        assert_eq!(
            graphify_budget("graphify query x --budget=1500"),
            Some(6000)
        );
        assert_eq!(graphify_budget("cargo test"), None);
        let value = serde_json::json!({
            "nodes": (0..2000)
                .map(|index| serde_json::json!({ "id": index, "name": "node" }))
                .collect::<Vec<_>>()
        });
        let text = format!("exit 0\n{}", serde_json::to_string(&value).unwrap());
        let bounded = bound_graphify("graphify query x --budget 100", &text);
        let body = bounded.strip_prefix("exit 0\n").unwrap();
        assert!(body.chars().count() <= 400);
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(parsed["truncated"], true);
    }
}
