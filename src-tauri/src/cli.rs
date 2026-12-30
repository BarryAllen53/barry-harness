use std::{path::PathBuf, process::ExitCode, sync::Arc};

use bh_types::ipc::{CloseReason, StreamFrame};

use crate::{commands::AppState, headless, turn::FrameSink};

const USAGE: &str = "\
Usage:
  barry exec <prompt...> [--project <dir>] [--model <provider/model>] [--json | --stream-json] [--allow-tool <name>]...
  barry completions <powershell|bash|zsh|fish|elvish>
  barry audit [--lines <n>]
  barry scheduler
  barry measure [--model <provider/model>] [--task <name>] [--repeat <n>] [--json]
  barry measure --tools [--json]
  barry tools [--days <n>] [--json]
  barry serve [--port <port>]
  barry acp [--model <provider/model>]";

pub fn dispatch(args: &[String]) -> Option<ExitCode> {
    let first = args.first()?.as_str();
    match first {
        "exec" => Some(run_async(exec(args))),
        "completions" => Some(completions(&args[1..])),
        "audit" => Some(audit(&args[1..])),
        "scheduler" => Some(run_async(scheduler())),
        "tools" => Some(run_async(async { tools(&args[1..]) })),
        "measure" => Some(run_async(measure(args[1..].to_vec()))),
        "acp" => Some(run_async(editor(&args[1..]))),
        _ => None,
    }
}

fn run_async<F>(future: F) -> ExitCode
where
    F: std::future::Future<Output = Result<(), String>>,
{
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
        .and_then(|runtime| runtime.block_on(future));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ExecArgs {
    prompt: String,
    project: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
    allowed_tools: Vec<String>,
    json: bool,
    stream_json: bool,
}

fn parse_model(raw: &str) -> Result<(Option<String>, String), String> {
    match raw.split_once('/') {
        Some((provider, model)) if !provider.is_empty() && !model.is_empty() => {
            Ok((Some(provider.to_owned()), model.to_owned()))
        }
        Some(_) => {
            Err("Use --model <provider/model>, for example anthropic/claude-sonnet-4-5.".to_owned())
        }
        None if !raw.is_empty() => Ok((None, raw.to_owned())),
        None => Err("--model needs a value.".to_owned()),
    }
}

async fn editor(args: &[String]) -> Result<(), String> {
    let (provider, model) = match args {
        [] => (None, None),
        [flag, raw] if flag == "--model" => {
            let (provider, model) = parse_model(raw)?;
            (provider, Some(model))
        }
        _ => return Err("Usage: barry acp [--model <provider/model>]".to_owned()),
    };
    crate::acp::serve(
        AppState::from_environment(),
        provider,
        model,
        tokio::io::stdin(),
        tokio::io::stdout(),
    )
    .await
}

fn parse_exec(args: &[String]) -> Result<ExecArgs, String> {
    let mut words = Vec::new();
    let mut project = None;
    let mut provider = None;
    let mut model = None;
    let mut allowed_tools = Vec::new();
    let mut json = false;
    let mut stream_json = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut value = |flag: &str| {
            rest.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value."))
        };
        match arg.as_str() {
            "--project" => project = Some(PathBuf::from(value("--project")?)),
            "--model" => {
                let (chosen, name) = parse_model(&value("--model")?)?;
                provider = chosen.or(provider);
                model = Some(name);
            }
            "--allow-tool" => {
                let tool = value("--allow-tool")?;
                if !allowed_tools.contains(&tool) {
                    allowed_tools.push(tool);
                }
            }
            "--json" => json = true,
            "--stream-json" => stream_json = true,
            "--help" | "-h" => return Err(USAGE.to_owned()),
            other if other.starts_with("--") => {
                return Err(format!("Unknown option: {other}\n{USAGE}"));
            }
            word => words.push(word.to_owned()),
        }
    }
    if json && stream_json {
        return Err("Choose either --json or --stream-json.".to_owned());
    }
    let prompt = words.join(" ");
    if prompt.trim().is_empty() {
        return Err(format!("Provide a prompt.\n{USAGE}"));
    }
    Ok(ExecArgs {
        prompt,
        project,
        provider,
        model,
        allowed_tools,
        json,
        stream_json,
    })
}

struct PrintSink {
    stream: bool,
}

impl FrameSink for PrintSink {
    fn send(&self, frame: StreamFrame) -> Result<(), String> {
        if self.stream {
            let line = serde_json::to_string(&frame).map_err(|error| error.to_string())?;
            println!("{line}");
        }
        Ok(())
    }
}

async fn exec(args: &[String]) -> Result<(), String> {
    let parsed = parse_exec(args)?;
    let state = AppState::from_environment();
    let sink = Arc::new(PrintSink {
        stream: parsed.stream_json,
    });
    let outcome = headless::run_once(
        &state,
        headless::Options {
            prompt: parsed.prompt,
            project: parsed.project,
            provider: parsed.provider,
            model: parsed.model,
            allowed_tools: parsed.allowed_tools,
        },
        sink,
    )
    .await?;
    if parsed.json {
        let body = serde_json::json!({
            "text": outcome.text,
            "close": outcome.close,
        });
        println!(
            "{}",
            serde_json::to_string(&body).map_err(|error| error.to_string())?
        );
    } else if !parsed.stream_json {
        println!("{}", outcome.text);
    }
    match outcome.close {
        CloseReason::Completed { .. } => Ok(()),
        CloseReason::Failed { error } => Err(error.message),
        CloseReason::Cancelled => Err("The run was cancelled.".to_owned()),
    }
}

const SUBCOMMANDS: &str = "exec completions audit scheduler measure tools serve acp";
const EXEC_OPTIONS: &str = "--project --model --json --stream-json --allow-tool --help";
const SHELLS: [&str; 5] = ["powershell", "bash", "zsh", "fish", "elvish"];

fn completion_script(shell: &str) -> Result<String, String> {
    let shell = shell.to_ascii_lowercase();
    let script = match shell.as_str() {
        "powershell" => format!(
            r#"
Register-ArgumentCompleter -Native -CommandName barry -ScriptBlock {{
    param($wordToComplete, $commandAst, $cursorPosition)
    $elements = $commandAst.CommandElements
    $previous = if ($elements.Count -ge 2) {{ $elements[$elements.Count - 1].Extent.Text }} else {{ '' }}
    $candidates = switch ($previous) {{
        'completions' {{ '{shells}' -split ' ' }}
        'exec' {{ '{options}' -split ' ' }}
        default {{ if ($elements.Count -le 2) {{ '{subs}' -split ' ' }} else {{ '{options}' -split ' ' }} }}
    }}
    $candidates | Where-Object {{ $_ -like "$wordToComplete*" }} | ForEach-Object {{
        [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)
    }}
}}
"#,
            shells = SHELLS.join(" "),
            options = EXEC_OPTIONS,
            subs = SUBCOMMANDS,
        ),
        "bash" => format!(
            r#"
_barry() {{
    local cur="${{COMP_WORDS[COMP_CWORD]}}"
    local prev="${{COMP_WORDS[COMP_CWORD-1]}}"
    local words
    case "$prev" in
        completions) words="{shells}" ;;
        exec) words="{options}" ;;
        *) if [ "$COMP_CWORD" -le 1 ]; then words="{subs}"; else words="{options}"; fi ;;
    esac
    COMPREPLY=( $(compgen -W "$words" -- "$cur") )
}}
complete -F _barry barry
"#,
            shells = SHELLS.join(" "),
            options = EXEC_OPTIONS,
            subs = SUBCOMMANDS,
        ),
        "zsh" => format!(
            r#"
#compdef barry
_barry() {{
    local -a subs options shells
    subs=({subs})
    options=({options})
    shells=({shells})
    if (( CURRENT == 2 )); then
        compadd -- $subs
    else
        case "${{words[2]}}" in
            completions) compadd -- $shells ;;
            *) compadd -- $options ;;
        esac
    fi
}}
compdef _barry barry
"#,
            shells = SHELLS.join(" "),
            options = EXEC_OPTIONS,
            subs = SUBCOMMANDS,
        ),
        "fish" => format!(
            r#"
complete -c barry -n "not __fish_seen_subcommand_from {subs}" -a "{subs}"
complete -c barry -n "__fish_seen_subcommand_from completions" -a "{shells}"
complete -c barry -n "__fish_seen_subcommand_from exec" -l project -r
complete -c barry -n "__fish_seen_subcommand_from exec" -l model -r
complete -c barry -n "__fish_seen_subcommand_from exec" -l json
complete -c barry -n "__fish_seen_subcommand_from exec" -l stream-json
complete -c barry -n "__fish_seen_subcommand_from exec" -l allow-tool -r
"#,
            shells = SHELLS.join(" "),
            subs = SUBCOMMANDS,
        ),
        "elvish" => format!(
            r"
set edit:completion:arg-completer[barry] = {{|@args|
    if (== (count $args) 2) {{
        put {subs}
    }} else {{
        put {shells} {options}
    }}
}}
",
            shells = SHELLS.join(" "),
            options = EXEC_OPTIONS,
            subs = SUBCOMMANDS,
        ),
        other => {
            return Err(format!(
                "Unknown shell: {other}. Use one of: {}.",
                SHELLS.join(", ")
            ));
        }
    };
    Ok(script.trim_start().to_owned())
}

fn completions(args: &[String]) -> ExitCode {
    let Some(shell) = args.first() else {
        eprintln!("Usage: barry completions <{}>", SHELLS.join("|"));
        return ExitCode::FAILURE;
    };
    match completion_script(shell) {
        Ok(script) => {
            println!("{script}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn audit_lines(args: &[String]) -> Result<usize, String> {
    let mut lines = 100;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--lines" {
            let raw = rest.next().ok_or("--lines needs a number.")?;
            lines = raw
                .parse::<usize>()
                .ok()
                .filter(|count| *count > 0)
                .ok_or("--lines needs a positive number.")?;
        } else {
            return Err(format!("Unknown option: {arg}\n{USAGE}"));
        }
    }
    Ok(lines)
}

fn audit(args: &[String]) -> ExitCode {
    let lines = match audit_lines(args) {
        Ok(lines) => lines,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let entries = crate::audit::read(lines);
    if entries.is_empty() {
        eprintln!("No audit entries yet. Turn the audit log on in Settings to start recording.");
        return ExitCode::SUCCESS;
    }
    for entry in entries {
        println!("{entry}");
    }
    ExitCode::SUCCESS
}

fn parse_measure(args: &[String]) -> Result<crate::measure::Options, String> {
    let mut options = crate::measure::Options {
        provider: None,
        model: None,
        tasks: Vec::new(),
        repeat: 1,
        json: false,
    };
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut value = |flag: &str| {
            rest.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value."))
        };
        match arg.as_str() {
            "--model" => {
                let (provider, model) = parse_model(&value("--model")?)?;
                options.provider = provider;
                options.model = Some(model);
            }
            "--task" => options.tasks.push(value("--task")?),
            "--repeat" => {
                options.repeat = value("--repeat")?
                    .parse()
                    .ok()
                    .filter(|count| (1..=10).contains(count))
                    .ok_or("--repeat needs a number from 1 to 10.")?;
            }
            "--json" => options.json = true,
            other => return Err(format!("Unknown option: {other}\n{USAGE}")),
        }
    }
    Ok(options)
}

fn parse_tools(args: &[String]) -> Result<crate::tool_report::Options, String> {
    let mut options = crate::tool_report::Options {
        days: None,
        json: false,
    };
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--days" => {
                let days = rest
                    .next()
                    .and_then(|raw| raw.parse().ok())
                    .filter(|days| (1..=3650).contains(days))
                    .ok_or("--days needs a number from 1 to 3650.")?;
                options.days = Some(days);
            }
            "--json" => options.json = true,
            other => return Err(format!("Unknown option: {other}\n{USAGE}")),
        }
    }
    Ok(options)
}

fn tools(args: &[String]) -> Result<(), String> {
    let options = parse_tools(args)?;
    crate::tool_report::run(&AppState::from_environment(), &options)
}

async fn measure(args: Vec<String>) -> Result<(), String> {
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--tools"] => return crate::tool_report::measure(false),
        ["--tools", "--json"] => return crate::tool_report::measure(true),
        _ => {}
    }
    let options = parse_measure(&args)?;
    crate::measure::run(&AppState::from_environment(), options).await
}

async fn scheduler() -> Result<(), String> {
    let state = AppState::with_history(Err(
        "The scheduler does not open the saved conversations.".to_owned()
    ));
    crate::automations::run_scheduler(&state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn measure_options_are_read_and_checked() {
        let options = parse_measure(&args(&[
            "--model",
            "openai/gpt-5",
            "--task",
            "find-value",
            "--repeat",
            "3",
        ]))
        .unwrap();
        assert_eq!(options.provider.as_deref(), Some("openai"));
        assert_eq!(options.model.as_deref(), Some("gpt-5"));
        assert_eq!(options.tasks, ["find-value"]);
        assert_eq!(options.repeat, 3);
        assert!(parse_measure(&args(&["--repeat", "0"])).is_err());
        assert!(parse_measure(&args(&["--what"])).is_err());
    }

    #[test]
    fn exec_collects_the_prompt_and_options() {
        let parsed = parse_exec(&args(&[
            "fix",
            "the build",
            "--project",
            "C:/work/app",
            "--model",
            "anthropic/claude-sonnet-4-5",
            "--allow-tool",
            "run_shell",
            "--allow-tool",
            "run_shell",
            "--json",
        ]))
        .unwrap();
        assert_eq!(parsed.prompt, "fix the build");
        assert_eq!(parsed.project, Some(PathBuf::from("C:/work/app")));
        assert_eq!(parsed.provider.as_deref(), Some("anthropic"));
        assert_eq!(parsed.model.as_deref(), Some("claude-sonnet-4-5"));
        assert_eq!(parsed.allowed_tools, vec!["run_shell".to_owned()]);
        assert!(parsed.json);
        assert!(!parsed.stream_json);
    }

    #[test]
    fn a_bare_model_keeps_the_current_provider() {
        let parsed = parse_exec(&args(&["hello", "--model", "gpt-5"])).unwrap();
        assert_eq!(parsed.provider, None);
        assert_eq!(parsed.model.as_deref(), Some("gpt-5"));
    }

    #[test]
    fn exec_errors_are_clear() {
        assert!(
            parse_exec(&args(&[]))
                .unwrap_err()
                .contains("Provide a prompt")
        );
        assert!(
            parse_exec(&args(&["hi", "--model"]))
                .unwrap_err()
                .contains("--model needs a value")
        );
        assert!(
            parse_exec(&args(&["hi", "--model", "provider/"]))
                .unwrap_err()
                .contains("provider/model")
        );
        assert!(
            parse_exec(&args(&["hi", "--bogus"]))
                .unwrap_err()
                .contains("Unknown option")
        );
        assert_eq!(
            parse_exec(&args(&["--help"])).unwrap_err(),
            USAGE.to_owned()
        );
    }

    #[test]
    fn every_shell_gets_a_script_mentioning_barry() {
        for shell in SHELLS {
            let script = completion_script(shell).unwrap();
            assert!(script.contains("barry"), "{shell}: {script}");
            assert!(script.contains("exec"), "{shell}: {script}");
            assert!(script.contains("completions"), "{shell}: {script}");
        }
        assert!(
            completion_script("PowerShell")
                .unwrap()
                .contains("Register-ArgumentCompleter")
        );
        assert!(
            completion_script("cmd")
                .unwrap_err()
                .contains("Unknown shell")
        );
    }

    #[test]
    fn audit_lines_defaults_to_a_hundred_and_rejects_bad_values() {
        assert_eq!(audit_lines(&[]).unwrap(), 100);
        assert_eq!(audit_lines(&args(&["--lines", "5"])).unwrap(), 5);
        assert!(audit_lines(&args(&["--lines", "0"])).is_err());
        assert!(audit_lines(&args(&["--lines", "x"])).is_err());
        assert!(audit_lines(&args(&["extra"])).is_err());
    }

    #[test]
    fn unknown_subcommands_fall_through_to_the_window() {
        assert!(dispatch(&args(&["--some-tauri-flag"])).is_none());
        assert!(dispatch(&[]).is_none());
    }
}
