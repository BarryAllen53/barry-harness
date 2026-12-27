use std::time::Duration;

use bh_types::ErrorCode;
use serde_json::Value;

use crate::{ToolContext, flag_arg, guard::ToolError, number_arg, optional_string, string_arg};

const TIMEOUT: Duration = Duration::from_secs(180);

pub fn is_read_only(name: &str) -> bool {
    matches!(
        name,
        "gh_status"
            | "gh_workflow_list"
            | "gh_schedule_get"
            | "gh_pr_list"
            | "gh_pr_view"
            | "gh_pr_checks"
            | "gh_issue_list"
            | "gh_run_list"
            | "gh_run_view"
            | "gh_repo_view"
            | "gh_release_list"
    )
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

#[allow(clippy::too_many_lines)]
fn argv(name: &str, input: &Value) -> Result<Vec<String>, ToolError> {
    let built = match name {
        "gh_schedule_get" | "gh_schedule_save" | "gh_schedule_delete" => {
            schedule_args(name, input)?
        }
        "gh_workflow_run" => vec!["workflow".into(), "run".into(), number(input, "id")?],
        "gh_workflow_list" => vec!["workflow".into(), "list".into(), "--all".into()],
        "gh_run_rerun" => {
            let mut args = vec!["run".into(), "rerun".into(), number(input, "id")?];
            if input["failed_only"] == true {
                args.push("--failed".into());
            }
            args
        }
        "gh_pr_comment" => {
            let text = body(input)?;
            if text.trim().is_empty() {
                return Err(ToolError::new(
                    ErrorCode::ToolInvalidInput,
                    "a comment is required",
                ));
            }
            vec![
                "pr".into(),
                "comment".into(),
                number(input, "number")?,
                format!("--body={text}"),
            ]
        }
        "gh_thread_resolve" => {
            let id = string_arg(input, "thread_id")?;
            if !id.starts_with("PRRT_")
                || id.len() > 160
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                return Err(ToolError::new(
                    ErrorCode::ToolInvalidInput,
                    "invalid review thread node ID",
                ));
            }
            vec!["api".into(),"graphql".into(),"-f".into(),"query=mutation($id:ID!){resolveReviewThread(input:{threadId:$id}){thread{isResolved}}}".into(),"-f".into(),format!("id={id}")]
        }
        "gh_status" => vec!["auth".to_owned(), "status".to_owned()],
        "gh_pr_list" => vec![
            "pr".to_owned(),
            "list".to_owned(),
            "--state".to_owned(),
            state(input, &["open", "closed", "merged", "all"])?,
            "--limit".to_owned(),
            limit(input)?,
        ],
        "gh_pr_view" => vec!["pr".to_owned(), "view".to_owned(), number(input, "number")?],
        "gh_pr_checks" => vec![
            "pr".to_owned(),
            "checks".to_owned(),
            number(input, "number")?,
        ],
        "gh_pr_create" => {
            let mut argv = vec![
                "pr".to_owned(),
                "create".to_owned(),
                "--title".to_owned(),
                title(input)?,
                "--body".to_owned(),
                body(input)?,
            ];
            if let Some(base) = optional_string(input, "base")? {
                argv.push("--base".to_owned());
                argv.push(safe_ref(&base)?);
            }
            if flag_arg(input, "draft") {
                argv.push("--draft".to_owned());
            }
            argv
        }
        "gh_pr_merge" => {
            let mut argv = vec![
                "pr".to_owned(),
                "merge".to_owned(),
                number(input, "number")?,
            ];
            let method = optional_string(input, "method")?.unwrap_or_else(|| "squash".to_owned());
            argv.push(match method.as_str() {
                "squash" => "--squash".to_owned(),
                "merge" => "--merge".to_owned(),
                "rebase" => "--rebase".to_owned(),
                other => {
                    return Err(ToolError::new(
                        ErrorCode::ToolInvalidInput,
                        format!("unknown merge method {other}; use squash, merge or rebase"),
                    ));
                }
            });
            if method != "rebase" {
                argv.push(format!(
                    "--body={}",
                    crate::attribution::merge_body(&body(input)?)
                ));
            }
            if flag_arg(input, "delete_branch") {
                argv.push("--delete-branch".to_owned());
            }
            argv
        }
        "gh_pr_review" => {
            let mut argv = vec![
                "pr".to_owned(),
                "review".to_owned(),
                number(input, "number")?,
            ];
            let action = string_arg(input, "action")?;
            argv.push(match action.as_str() {
                "approve" => "--approve".to_owned(),
                "comment" => "--comment".to_owned(),
                "request-changes" => "--request-changes".to_owned(),
                other => {
                    return Err(ToolError::new(
                        ErrorCode::ToolInvalidInput,
                        format!(
                            "unknown review action {other}; use approve, comment or request-changes"
                        ),
                    ));
                }
            });
            if let Some(body) = optional_string(input, "body")? {
                if body.chars().count() > 60_000 {
                    return Err(ToolError::new(
                        ErrorCode::ToolInvalidInput,
                        "the review body is longer than 60000 characters",
                    ));
                }
                argv.push("--body".to_owned());
                argv.push(body);
            }
            argv
        }
        "gh_issue_list" => vec![
            "issue".to_owned(),
            "list".to_owned(),
            "--state".to_owned(),
            state(input, &["open", "closed", "all"])?,
            "--limit".to_owned(),
            limit(input)?,
        ],
        "gh_issue_create" => vec![
            "issue".to_owned(),
            "create".to_owned(),
            "--title".to_owned(),
            title(input)?,
            "--body".to_owned(),
            body(input)?,
        ],
        "gh_run_list" => vec![
            "run".to_owned(),
            "list".to_owned(),
            "--limit".to_owned(),
            limit(input)?,
        ],
        "gh_run_view" => vec!["run".to_owned(), "view".to_owned(), number(input, "id")?],
        "gh_repo_view" => vec!["repo".to_owned(), "view".to_owned()],
        "gh_release_list" => vec![
            "release".to_owned(),
            "list".to_owned(),
            "--limit".to_owned(),
            limit(input)?,
        ],
        "gh_release_create" => {
            let mut argv = vec![
                "release".to_owned(),
                "create".to_owned(),
                safe_ref(&string_arg(input, "tag")?)?,
            ];
            if let Some(title) = optional_string(input, "title")? {
                argv.push("--title".to_owned());
                argv.push(title);
            }
            argv.push("--notes".to_owned());
            argv.push(body(input)?);
            if flag_arg(input, "draft") {
                argv.push("--draft".to_owned());
            }
            argv
        }
        other => {
            return Err(ToolError::new(
                ErrorCode::ToolInvalidInput,
                format!("there is no GitHub tool named {other}"),
            ));
        }
    };
    Ok(built)
}

fn schedule_args(name: &str, input: &Value) -> Result<Vec<String>, ToolError> {
    use base64::Engine as _;
    let invalid = |message: &str| ToolError::new(ErrorCode::ToolInvalidInput, message);
    let label = string_arg(input, "name")?;
    if label.is_empty()
        || label.len() > 48
        || !label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(invalid(
            "Use a schedule name of 1 to 48 lowercase letters, digits or hyphens.",
        ));
    }
    let path =
        format!("repos/{{owner}}/{{repo}}/contents/.github/workflows/barry-schedule-{label}.yml");
    let mut args = vec!["api".into(), path];
    if name == "gh_schedule_get" {
        args.extend([
            "--jq".into(),
            "{sha, path, content: (.content | @base64d)}".into(),
        ]);
        return Ok(args);
    }
    let delete = name == "gh_schedule_delete";
    let sha = optional_string(input, "sha")?;
    if let Some(value) = &sha {
        if !matches!(value.len(), 40 | 64) || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid("Use the file SHA from gh_schedule_get."));
        }
    } else if delete {
        return Err(invalid(
            "Deleting a schedule requires the current file SHA.",
        ));
    }
    let action = if delete { "Remove" } else { "Configure" };
    args.extend([
        "--method".into(),
        if delete {
            "DELETE".into()
        } else {
            "PUT".into()
        },
        "-f".into(),
        format!(
            "message={action} schedule {label}\n\n{}",
            bh_process::COAUTHOR
        ),
    ]);
    if let Some(value) = sha {
        args.extend(["-f".into(), format!("sha={value}")]);
    }
    if !delete {
        let workflow = input["workflow_id"]
            .as_u64()
            .filter(|id| *id > 0)
            .ok_or_else(|| invalid("Use a positive numeric workflow ID."))?;
        let cron = string_arg(input, "cron")?;
        if !valid_schedule(&cron) {
            return Err(invalid(
                "Use five UTC cron fields with numbers, wildcards, ranges, lists or steps. The shortest interval is five minutes.",
            ));
        }
        let yaml = format!(
            r"name: Barry schedule {label}
on:
  schedule:
    - cron: '{cron}'
permissions:
  actions: write
jobs:
  dispatch:
    runs-on: ubuntu-latest
    timeout-minutes: 5
    steps:
      - name: Dispatch workflow
        env:
          GH_TOKEN: ${{{{ github.token }}}}
          GH_REPO: ${{{{ github.repository }}}}
        run: gh workflow run {workflow}
"
        );
        let content = base64::engine::general_purpose::STANDARD.encode(yaml);
        args.extend(["-f".into(), format!("content={content}")]);
    }
    args.extend(["--jq".into(), ".commit.html_url".into()]);
    Ok(args)
}

fn valid_schedule(cron: &str) -> bool {
    let fields: Vec<_> = cron.split(' ').collect();
    if fields.len() != 5 || cron.len() > 120 {
        return false;
    }
    let mut minutes = [false; 60];
    for (index, (field, (min, max))) in fields
        .iter()
        .zip([(0, 59), (0, 23), (1, 31), (1, 12), (0, 6)])
        .enumerate()
    {
        let number = |s: &str| {
            s.parse::<usize>()
                .ok()
                .filter(|n| s.bytes().all(|b| b.is_ascii_digit()) && (min..=max).contains(n))
        };
        for part in field.split(',') {
            let (base, step) = if let Some((base, step)) = part.split_once('/') {
                let Some(step) = step.parse::<usize>().ok().filter(|n| {
                    *n > 0 && *n <= max + 1 && step.bytes().all(|b| b.is_ascii_digit())
                }) else {
                    return false;
                };
                (base, step)
            } else {
                (part, 1)
            };
            let (start, end) = if base == "*" {
                (min, max)
            } else if let Some((a, b)) = base.split_once('-') {
                let (Some(a), Some(b)) = (number(a), number(b)) else {
                    return false;
                };
                if a > b {
                    return false;
                }
                (a, b)
            } else if let Some(n) = number(base) {
                if part.contains('/') {
                    return false;
                }
                (n, n)
            } else {
                return false;
            };
            if index == 0 {
                for minute in (start..=end).step_by(step) {
                    minutes[minute] = true;
                }
            }
        }
    }
    (0..60).all(|m| !minutes[m] || (1..5).all(|d| !minutes[(m + d) % 60]))
}

fn state(input: &Value, allowed: &[&str]) -> Result<String, ToolError> {
    let value = optional_string(input, "state")?.unwrap_or_else(|| "open".to_owned());
    if allowed.contains(&value.as_str()) {
        Ok(value)
    } else {
        Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("unknown state {value}"),
        ))
    }
}

fn limit(input: &Value) -> Result<String, ToolError> {
    Ok(number_arg(input, "limit")?
        .unwrap_or(20)
        .clamp(1, 100)
        .to_string())
}

fn number(input: &Value, key: &str) -> Result<String, ToolError> {
    let value = number_arg(input, key)?
        .ok_or_else(|| ToolError::new(ErrorCode::ToolInvalidInput, format!("{key} is required")))?;
    Ok(value.to_string())
}

fn title(input: &Value) -> Result<String, ToolError> {
    let value = string_arg(input, "title")?;
    if value.trim().is_empty() || value.chars().count() > 200 {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "the title must be between 1 and 200 characters",
        ));
    }
    Ok(value)
}

fn body(input: &Value) -> Result<String, ToolError> {
    let value = optional_string(input, "body")?.unwrap_or_default();
    if value.chars().count() > 60_000 {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "the body is longer than 60000 characters",
        ));
    }
    Ok(value)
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
            "the name is not one git can use",
        ))
    }
}

async fn execute(context: &ToolContext<'_>, argv: &[String]) -> Result<String, ToolError> {
    if argv.is_empty() {
        return Err(ToolError::new(ErrorCode::ToolFailed, "empty command"));
    }
    let captured = match crate::exec::run(
        context,
        "gh",
        argv,
        &[
            ("GH_PROMPT_DISABLED", "1"),
            ("GH_NO_UPDATE_NOTIFIER", "1"),
            ("NO_COLOR", "1"),
        ],
        TIMEOUT,
    )
    .await
    {
        Ok(captured) => captured,
        Err(crate::exec::Failure::Start(message)) => {
            return Err(ToolError::new(ErrorCode::ToolFailed, message));
        }
        Err(crate::exec::Failure::Stopped) => {
            return Err(ToolError::new(
                ErrorCode::Cancelled,
                "the GitHub command was stopped",
            ));
        }
        Err(crate::exec::Failure::TimedOut) => {
            return Err(ToolError::new(
                ErrorCode::ToolTimeout,
                "the GitHub command ran longer than 180 seconds and was stopped",
            ));
        }
    };
    let text = crate::truncate::middle(&captured.text);
    let code = captured.code.unwrap_or(-1);
    let head = format!("gh {}", argv.join(" "));
    let checks_query = argv.first().is_some_and(|part| part == "pr")
        && argv.get(1).is_some_and(|part| part == "checks");
    if code == 0 || (checks_query && matches!(code, 1 | 8)) {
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
#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{argv, is_read_only, limit, title};

    #[test]
    fn remote_schedule_validation_and_revision_guards() {
        use serde_json::json;
        for cron in ["0 9 * * 1-5", "*/5 * * * *", "15,45 6-18/2 * * 0"] {
            assert!(super::valid_schedule(cron), "{cron}");
        }
        for cron in [
            "* * * * *",
            "*/0 * * * *",
            "0,59 1 * * *",
            "0 24 * * *",
            "0 2 * * 7",
            "0 2 * * *\njobs:",
            "0 2 * * '",
        ] {
            assert!(!super::valid_schedule(cron), "{cron}");
        }
        let args = json!({"name":"nightly","workflow_id":47,"cron":"15 3 * * *"});
        assert!(
            argv("gh_schedule_save", &args)
                .unwrap()
                .contains(&"PUT".into())
        );
        assert!(argv("gh_schedule_delete", &args).is_err());
        assert!(argv("gh_schedule_get", &json!({"name":"../other"})).is_err());
        assert!(
            argv(
                "gh_schedule_delete",
                &json!({"name":"nightly","sha":"a".repeat(40)})
            )
            .unwrap()
            .contains(&"DELETE".into())
        );
    }
    #[test]
    fn review_writes_keep_parameters_separate() {
        for name in ["gh_thread_resolve", "gh_run_rerun", "gh_pr_comment"] {
            assert!(!is_read_only(name));
        }
        assert!(
            argv(
                "gh_thread_resolve",
                &serde_json::json!({"thread_id":"PRRT_1\n-f"})
            )
            .is_err()
        );
        assert_eq!(
            argv(
                "gh_run_rerun",
                &serde_json::json!({"id":42,"failed_only":true})
            )
            .unwrap(),
            ["run", "rerun", "42", "--failed"]
        );
        assert_eq!(
            argv(
                "gh_pr_comment",
                &serde_json::json!({"number":1,"body":"--help"})
            )
            .unwrap()[3],
            "--body=--help"
        );
    }
    #[test]
    fn creating_and_merging_need_approval() {
        assert!(!is_read_only("gh_pr_create"));
        assert!(!is_read_only("gh_issue_create"));
        assert!(!is_read_only("gh_pr_merge"));
        assert!(!is_read_only("gh_pr_review"));
        assert!(!is_read_only("gh_release_create"));
        assert!(is_read_only("gh_pr_list"));
        assert!(is_read_only("gh_pr_checks"));
        assert!(is_read_only("gh_release_list"));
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
    fn a_merge_defaults_to_squash() {
        let built = argv("gh_pr_merge", &json!({ "number": 7 })).unwrap();
        assert_eq!(&built[..4], ["pr", "merge", "7", "--squash"]);
        assert_eq!(built[4], format!("--body={}", bh_process::COAUTHOR));
    }

    #[test]
    fn coauthor_only_applies_to_new_commit_messages() {
        let credit = bh_process::COAUTHOR;
        let args = json!({"number":7,"method":"merge","body":format!("Details\n\n{credit}"),"delete_branch":true});
        let merge = argv("gh_pr_merge", &args).unwrap();
        assert_eq!(merge[4], format!("--body=Details\n\n{credit}"));
        assert_eq!(merge[5], "--delete-branch");
        let rebase = argv("gh_pr_merge", &json!({"number":7,"method":"rebase"})).unwrap();
        assert_eq!(rebase, ["pr", "merge", "7", "--rebase"]);
        let schedule =
            json!({"name":"nightly","workflow_id":47,"cron":"15 3 * * *","sha":"a".repeat(40)});
        for name in ["gh_schedule_save", "gh_schedule_delete"] {
            assert!(
                argv(name, &schedule)
                    .unwrap()
                    .iter()
                    .any(|s| s.starts_with("message=") && s.ends_with(credit))
            );
        }
        let pr = argv("gh_pr_create", &json!({"title":"Title","body":"Details"})).unwrap();
        assert!(!pr.join(" ").contains(credit));
    }

    #[test]
    fn a_release_tag_keeps_its_name() {
        let built = argv(
            "gh_release_create",
            &json!({ "tag": "v0.2.0", "title": "0.2.0", "body": "notes" }),
        )
        .unwrap();
        assert_eq!(built[2], "v0.2.0");
        assert!(built.contains(&"--notes".to_owned()));
    }

    #[test]
    fn an_unknown_state_is_refused() {
        assert!(argv("gh_pr_list", &json!({ "state": "everything" })).is_err());
    }

    #[test]
    fn a_branch_that_looks_like_a_flag_is_refused() {
        assert!(argv("gh_pr_create", &json!({ "title": "x", "base": "--main" })).is_err());
    }

    #[test]
    fn an_unknown_review_action_is_refused() {
        assert!(argv("gh_pr_review", &json!({ "number": 1, "action": "shrug" })).is_err());
    }

    #[test]
    fn a_limit_is_checked_and_clamped() {
        assert_eq!(limit(&json!({ "limit": 500 })).unwrap(), "100");
        assert_eq!(limit(&json!({ "limit": 0 })).unwrap(), "1");
        assert_eq!(limit(&json!({ "limit": "50" })).unwrap(), "50");
        assert!(limit(&json!({ "limit": "many" })).is_err());
        assert!(limit(&json!({ "limit": -5 })).is_err());
    }

    #[test]
    fn a_title_limit_counts_characters_not_bytes() {
        let text = "ğ".repeat(120);
        assert!(title(&json!({ "title": text })).is_ok());
    }
}
