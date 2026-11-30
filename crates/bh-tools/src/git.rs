use std::{process::Stdio, time::Duration};

use bh_types::ErrorCode;
use serde_json::Value;
use tokio::process::Command;

use crate::{
    ToolContext, flag_arg,
    guard::{ToolError, resolve},
    number_arg, optional_string, relative, string_arg,
};

const TIMEOUT: Duration = Duration::from_secs(180);
const MAX_OUTPUT_CHARS: usize = 30_000;

pub fn is_read_only(name: &str) -> bool {
    matches!(name, "git_status" | "git_diff" | "git_log" | "git_remote")
}

pub async fn run(name: &str, context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    if name == "git_commit" && flag_arg(args, "add_all") {
        let staged = argv("git_add", context, &serde_json::json!({ "all": true }))?;
        execute(context, &staged).await?;
    }
    let built = argv(name, context, args)?;
    execute(context, &built).await
}

#[allow(clippy::too_many_lines)]
fn argv(name: &str, context: &ToolContext<'_>, input: &Value) -> Result<Vec<String>, ToolError> {
    let mut built: Vec<String> = Vec::new();
    match name {
        "git_init" => {
            built = vec!["init".to_owned()];
        }
        "git_status" => {
            built = ["status", "--porcelain=v1", "--branch"]
                .map(str::to_owned)
                .to_vec();
        }
        "git_diff" => {
            built.push("diff".to_owned());
            if flag_arg(input, "staged") {
                built.push("--staged".to_owned());
            }
            if let Some(path) = optional_string(input, "path")? {
                built.push("--".to_owned());
                built.push(relative(context.root, &resolve(context.root, &path)?));
            }
        }
        "git_log" => {
            let limit = number_arg(input, "limit")?.unwrap_or(20).clamp(1, 200);
            built = vec![
                "log".to_owned(),
                "--oneline".to_owned(),
                format!("-n{limit}"),
            ];
            if let Some(path) = optional_string(input, "path")? {
                built.push("--".to_owned());
                built.push(relative(context.root, &resolve(context.root, &path)?));
            }
        }
        "git_add" => {
            built.push("add".to_owned());
            if flag_arg(input, "all") {
                built.push("-A".to_owned());
            } else {
                let paths = match input.get("paths").and_then(Value::as_array) {
                    Some(paths) if !paths.is_empty() => paths.clone(),
                    _ => {
                        return Err(ToolError::new(
                            ErrorCode::ToolInvalidInput,
                            "git_add needs paths or all",
                        ));
                    }
                };
                built.push("--".to_owned());
                for path in paths {
                    let raw = path.as_str().ok_or_else(|| {
                        ToolError::new(ErrorCode::ToolInvalidInput, "a path must be a string")
                    })?;
                    built.push(relative(context.root, &resolve(context.root, raw)?));
                }
            }
        }
        "git_commit" => {
            let message = string_arg(input, "message")?;
            if message.trim().is_empty() || message.len() > 4_000 {
                return Err(ToolError::new(
                    ErrorCode::ToolInvalidInput,
                    "the commit message must be between 1 and 4000 bytes",
                ));
            }
            built = vec!["commit".to_owned(), "-m".to_owned(), message];
        }
        "git_push" => {
            built = vec!["push".to_owned()];
            built.push(safe_name(
                &optional_string(input, "remote")?.unwrap_or_else(|| "origin".to_owned()),
                "remote",
            )?);
            if let Some(branch) = optional_string(input, "branch")? {
                built.push(safe_name(&branch, "branch")?);
            }
        }
        "git_pull" => {
            built = vec!["pull".to_owned()];
            if let Some(remote) = optional_string(input, "remote")? {
                built.push(safe_name(&remote, "remote")?);
            }
            if let Some(branch) = optional_string(input, "branch")? {
                built.push(safe_name(&branch, "branch")?);
            }
        }
        "git_fetch" => {
            built = vec!["fetch".to_owned()];
            if let Some(remote) = optional_string(input, "remote")? {
                built.push(safe_name(&remote, "remote")?);
            }
        }
        "git_checkout" => {
            let branch = safe_name(&string_arg(input, "branch")?, "branch")?;
            built = vec!["checkout".to_owned()];
            if flag_arg(input, "create") {
                built.push("-b".to_owned());
            }
            built.push(branch);
        }
        "git_stash" => {
            let action = optional_string(input, "action")?.unwrap_or_else(|| "push".to_owned());
            match action.as_str() {
                "push" | "pop" | "apply" | "list" | "drop" => {
                    built = vec!["stash".to_owned(), action.clone()];
                    if action == "push"
                        && let Some(message) = optional_string(input, "message")?
                    {
                        built.push("-m".to_owned());
                        built.push(message);
                    }
                }
                other => {
                    return Err(ToolError::new(
                        ErrorCode::ToolInvalidInput,
                        format!("unknown stash action {other}"),
                    ));
                }
            }
        }
        "git_remote" => {
            built = vec!["remote".to_owned(), "-v".to_owned()];
        }
        other => {
            return Err(ToolError::new(
                ErrorCode::ToolInvalidInput,
                format!("there is no git tool named {other}"),
            ));
        }
    }
    Ok(built)
}

async fn execute(context: &ToolContext<'_>, argv: &[String]) -> Result<String, ToolError> {
    let child = Command::new("git")
        .args(argv)
        .current_dir(context.root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("GIT_ASKPASS", "echo")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            ToolError::new(
                ErrorCode::ToolFailed,
                format!("git could not start: {error}. Install Git and restart Barry."),
            )
        })?;
    let outcome = tokio::select! {
        () = context.cancel.cancelled() => {
            return Err(ToolError::new(ErrorCode::Cancelled, "the git command was stopped"));
        }
        result = tokio::time::timeout(TIMEOUT, child.wait_with_output()) => result,
    };
    let output = match outcome {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            return Err(ToolError::new(
                ErrorCode::ToolFailed,
                format!("git failed: {error}"),
            ));
        }
        Err(_) => {
            return Err(ToolError::new(
                ErrorCode::ToolTimeout,
                "git ran longer than 180 seconds and was stopped",
            ));
        }
    };
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    let text = truncate(&text);
    let code = output.status.code().unwrap_or(-1);
    if output.status.success() {
        let head = format!(
            "git {} (exit {code})",
            argv.first().map_or("", String::as_str)
        );
        Ok(if text.trim().is_empty() {
            format!("{head}, no output")
        } else {
            format!("{head}\n{text}")
        })
    } else {
        Err(ToolError::new(
            ErrorCode::ToolFailed,
            format!(
                "git {} failed with exit {code}\n{text}",
                argv.first().map_or("", String::as_str)
            ),
        ))
    }
}

fn safe_name(value: &str, what: &str) -> Result<String, ToolError> {
    let valid = !value.is_empty()
        && value.len() <= 200
        && !value.starts_with('-')
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-' | '/')
        });
    if valid {
        Ok(value.to_owned())
    } else {
        Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("{what} is not a name git can use"),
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
    use std::path::Path;

    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::argv;
    use crate::{Shell, ToolContext};

    fn context(root: &Path) -> ToolContext<'_> {
        ToolContext {
            session: "test",
            root,
            shell: Shell::Auto,
            cancel: CancellationToken::new(),
            output: None,
        }
    }

    #[test]
    fn a_branch_name_cannot_start_with_a_flag() {
        let root = std::env::temp_dir();
        let error = argv(
            "git_checkout",
            &context(&root),
            &json!({ "branch": "--orphan" }),
        )
        .unwrap_err();
        assert!(error.message.contains("not a name git can use"));
    }

    #[test]
    fn commit_keeps_the_message_as_one_argument() {
        let root = std::env::temp_dir();
        let built = argv(
            "git_commit",
            &context(&root),
            &json!({ "message": "fix: one thing\n\nand another" }),
        )
        .unwrap();
        assert_eq!(built[0], "commit");
        assert_eq!(built[2], "fix: one thing\n\nand another");
    }

    #[test]
    fn push_defaults_to_origin() {
        let root = std::env::temp_dir();
        let built = argv("git_push", &context(&root), &json!({})).unwrap();
        assert_eq!(built, ["push", "origin"]);
    }
}
