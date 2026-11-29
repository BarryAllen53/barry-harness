use std::{process::Stdio, time::Duration};

use bh_types::ErrorCode;
use serde_json::Value;
use tokio::process::Command;

use crate::{ToolContext, flag_arg, guard::ToolError, number_arg, optional_string, string_arg};

const TIMEOUT: Duration = Duration::from_secs(180);
const MAX_OUTPUT_CHARS: usize = 30_000;

pub fn is_read_only(name: &str) -> bool {
    !matches!(name, "gh_pr_create" | "gh_issue_create")
}

pub async fn run(
    name: &str,
    context: &ToolContext<'_>,
    input: &Value,
) -> Result<String, ToolError> {
    if !crate::which("gh") {
        return Err(ToolError::new(
            ErrorCode::ToolFailed,
            "the GitHub CLI (gh) is not installed. Install it, run gh auth login, then try again.",
        ));
    }
    let built = argv(name, input)?;
    execute(context, &built).await
}

fn argv(name: &str, input: &Value) -> Result<Vec<String>, ToolError> {
    let mut built: Vec<String>;
    match name {
        "gh_status" => {
            built = vec!["auth".to_owned(), "status".to_owned()];
        }
        "gh_pr_list" => {
            built = vec![
                "pr".to_owned(),
                "list".to_owned(),
                "--state".to_owned(),
                state(input)?,
                "--limit".to_owned(),
                limit(input),
            ];
        }
        "gh_pr_view" => {
            built = vec!["pr".to_owned(), "view".to_owned(), number(input, "number")?];
        }
        "gh_pr_create" => {
            built = vec![
                "pr".to_owned(),
                "create".to_owned(),
                "--title".to_owned(),
                title(input)?,
                "--body".to_owned(),
                body(input),
            ];
            if let Some(base) = optional_string(input, "base")? {
                built.push("--base".to_owned());
                built.push(safe_ref(&base)?);
            }
            if flag_arg(input, "draft") {
                built.push("--draft".to_owned());
            }
        }
        "gh_issue_list" => {
            built = vec![
                "issue".to_owned(),
                "list".to_owned(),
                "--state".to_owned(),
                state(input)?,
                "--limit".to_owned(),
                limit(input),
            ];
        }
        "gh_issue_create" => {
            built = vec![
                "issue".to_owned(),
                "create".to_owned(),
                "--title".to_owned(),
                title(input)?,
                "--body".to_owned(),
                body(input),
            ];
        }
        "gh_run_list" => {
            built = vec![
                "run".to_owned(),
                "list".to_owned(),
                "--limit".to_owned(),
                limit(input),
            ];
        }
        "gh_repo_view" => {
            built = vec!["repo".to_owned(), "view".to_owned()];
        }
        other => {
            return Err(ToolError::new(
                ErrorCode::ToolInvalidInput,
                format!("there is no GitHub tool named {other}"),
            ));
        }
    }
    Ok(built)
}

fn state(input: &Value) -> Result<String, ToolError> {
    let value = optional_string(input, "state")?.unwrap_or_else(|| "open".to_owned());
    match value.as_str() {
        "open" | "closed" | "merged" | "all" => Ok(value),
        other => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("unknown state {other}; use open, closed, merged or all"),
        )),
    }
}

fn limit(input: &Value) -> String {
    number_arg(input, "limit")
        .ok()
        .flatten()
        .unwrap_or(20)
        .clamp(1, 100)
        .to_string()
}

fn number(input: &Value, key: &str) -> Result<String, ToolError> {
    let value = number_arg(input, key)?
        .ok_or_else(|| ToolError::new(ErrorCode::ToolInvalidInput, format!("{key} is required")))?;
    Ok(value.to_string())
}

fn title(input: &Value) -> Result<String, ToolError> {
    let value = string_arg(input, "title")?;
    if value.trim().is_empty() || value.len() > 200 {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "the title must be between 1 and 200 characters",
        ));
    }
    Ok(value)
}

fn body(input: &Value) -> String {
    let value = optional_string(input, "body")
        .ok()
        .flatten()
        .unwrap_or_default();
    value.chars().take(60_000).collect()
}

fn safe_ref(value: &str) -> Result<String, ToolError> {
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
            "the branch is not a name git can use",
        ))
    }
}

async fn execute(context: &ToolContext<'_>, argv: &[String]) -> Result<String, ToolError> {
    let Some((program, rest)) = argv.split_first() else {
        return Err(ToolError::new(ErrorCode::ToolFailed, "empty command"));
    };
    let child = Command::new(program)
        .args(rest)
        .current_dir(context.root)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            ToolError::new(
                ErrorCode::ToolFailed,
                format!("{program} could not start: {error}"),
            )
        })?;
    let outcome = tokio::select! {
        () = context.cancel.cancelled() => {
            return Err(ToolError::new(ErrorCode::Cancelled, "the GitHub command was stopped"));
        }
        result = tokio::time::timeout(TIMEOUT, child.wait_with_output()) => result,
    };
    let output = match outcome {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            return Err(ToolError::new(
                ErrorCode::ToolFailed,
                format!("{program} failed: {error}"),
            ));
        }
        Err(_) => {
            return Err(ToolError::new(
                ErrorCode::ToolTimeout,
                "the GitHub command ran longer than 180 seconds and was stopped",
            ));
        }
    };
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    let text = truncate(&text);
    let code = output.status.code().unwrap_or(-1);
    let head = format!("gh {}", rest.join(" "));
    if output.status.success() {
        Ok(if text.trim().is_empty() {
            format!("{head}: exit {code}, no output")
        } else {
            format!("{head}: exit {code}\n{text}")
        })
    } else {
        Err(ToolError::new(
            ErrorCode::ToolFailed,
            format!("{head}: exit {code}\n{text}"),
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
    use serde_json::json;

    use super::{argv, is_read_only};

    #[test]
    fn creating_a_pull_request_needs_approval() {
        assert!(!is_read_only("gh_pr_create"));
        assert!(!is_read_only("gh_issue_create"));
        assert!(is_read_only("gh_pr_list"));
        assert!(is_read_only("gh_status"));
    }

    #[test]
    fn a_title_stays_one_argument() {
        let built = argv(
            "gh_pr_create",
            &json!({ "title": "Fix: one thing", "body": "Body", "base": "main", "draft": true }),
        )
        .unwrap();
        assert_eq!(built[0], "pr");
        assert_eq!(built[3], "Fix: one thing");
        assert!(built.contains(&"--draft".to_owned()));
    }

    #[test]
    fn an_unknown_state_is_refused() {
        assert!(argv("gh_pr_list", &json!({ "state": "everything" })).is_err());
    }

    #[test]
    fn a_branch_that_looks_like_a_flag_is_refused() {
        assert!(argv("gh_pr_create", &json!({ "title": "x", "base": "--main" })).is_err());
    }
}
