use std::time::Duration;

use bh_types::ErrorCode;
use serde_json::Value;

use crate::{
    ToolContext, flag_arg,
    guard::{ToolError, resolve},
    number_arg, optional_string, relative, string_arg,
};

const TIMEOUT: Duration = Duration::from_secs(180);
const GIT_ENV: &[(&str, &str)] = &[
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_PAGER", "cat"),
    ("GIT_ASKPASS", "echo"),
    ("GIT_CONFIG_COUNT", "1"),
    ("GIT_CONFIG_KEY_0", "core.quotepath"),
    ("GIT_CONFIG_VALUE_0", "false"),
];

pub fn linked_checkout(root: &std::path::Path, name: &str) -> Result<std::path::PathBuf, String> {
    if name.is_empty()
        || name.len() > 64
        || name.starts_with('-')
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("Invalid checkout name.".into());
    }
    let raw = format!(".barry/worktrees/{name}");
    let base = resolve(root, ".").map_err(|e| e.message)?;
    let target = resolve(root, &raw).map_err(|e| e.message)?;
    if target != base.join(raw) {
        return Err("Redirected checkout paths are not supported.".into());
    }
    let pointer = std::fs::read_to_string(target.join(".git"))
        .map_err(|_| "Create this checkout with git_worktree_create first.")?;
    let metadata = pointer
        .trim()
        .strip_prefix("gitdir: ")
        .ok_or("Invalid checkout metadata.")?;
    let metadata = target
        .join(metadata)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let managed = base
        .join(".git/worktrees")
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if metadata.parent() != Some(managed.as_path()) {
        return Err("The linked checkout belongs to a different repository.".into());
    }
    let back = std::fs::read_to_string(metadata.join("gitdir")).map_err(|e| e.to_string())?;
    if metadata
        .join(back.trim())
        .canonicalize()
        .map_err(|e| e.to_string())?
        != target
            .join(".git")
            .canonicalize()
            .map_err(|e| e.to_string())?
    {
        return Err("The linked checkout does not match its repository.".into());
    }
    Ok(target)
}

pub fn is_read_only(name: &str) -> bool {
    matches!(
        name,
        "git_status"
            | "git_diff"
            | "git_log"
            | "git_remote"
            | "git_branches"
            | "git_tags"
            | "git_show"
            | "git_diff_stat"
            | "git_blame"
            | "git_worktrees"
            | "git_stash_list"
    )
}

pub async fn run(name: &str, context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    if name == "git_commit" && flag_arg(args, "add_all") {
        let staged = argv("git_add", context, &serde_json::json!({ "all": true }))?;
        execute(context, &staged).await?;
    }
    if name == "git_checkout" && !flag_arg(args, "create") {
        verify_checkout(context, args).await?;
    }
    let mut input = args.clone();
    if name == "git_worktree_diff" {
        let head = execute(
            context,
            &["rev-parse".into(), "--verify".into(), "HEAD".into()],
        )
        .await?;
        let id = head.lines().nth(1).unwrap_or_default().trim();
        if !matches!(id.len(), 40 | 64) || !id.bytes().all(|v| v.is_ascii_hexdigit()) {
            return Err(ToolError::new(
                ErrorCode::ToolFailed,
                "could not resolve the current commit",
            ));
        }
        input["base_commit"] = Value::String(id.into());
    }
    let built = argv(name, context, &input)?;
    execute(context, &built).await
}

async fn resolves(context: &ToolContext<'_>, revision: String) -> Result<bool, ToolError> {
    let captured = crate::exec::run(
        context,
        "git",
        &[
            "rev-parse".to_owned(),
            "--verify".to_owned(),
            "--quiet".to_owned(),
            revision,
        ],
        GIT_ENV,
        TIMEOUT,
    )
    .await
    .map_err(|error| match error {
        crate::exec::Failure::Start(message) => ToolError::new(ErrorCode::ToolFailed, message),
        crate::exec::Failure::Stopped => {
            ToolError::new(ErrorCode::Cancelled, "the git command was stopped")
        }
        crate::exec::Failure::TimedOut => ToolError::new(
            ErrorCode::ToolTimeout,
            "git ran longer than 180 seconds and was stopped",
        ),
    })?;
    Ok(captured.code == Some(0))
}

async fn verify_checkout(context: &ToolContext<'_>, input: &Value) -> Result<(), ToolError> {
    let branch = safe_name(&string_arg(input, "branch")?, "branch")?;
    if resolves(context, format!("{branch}^{{commit}}")).await?
        || resolves(context, format!("refs/remotes/origin/{branch}^{{commit}}")).await?
    {
        return Ok(());
    }
    Err(ToolError::new(
        ErrorCode::ToolInvalidInput,
        format!("there is no branch or commit named {branch}"),
    ))
}

#[allow(clippy::too_many_lines)]
fn argv(name: &str, context: &ToolContext<'_>, input: &Value) -> Result<Vec<String>, ToolError> {
    let mut built: Vec<String> = Vec::new();
    match name {
        "git_worktree_create"
        | "git_worktree_diff"
        | "git_worktree_merge"
        | "git_worktree_remove" => {
            let label = string_arg(input, "name")?;
            if label.is_empty()
                || label.len() > 64
                || label.starts_with('-')
                || !label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            {
                return Err(ToolError::new(
                    ErrorCode::ToolInvalidInput,
                    "use a short worktree name with letters, digits, underscores and hyphens",
                ));
            }
            let raw = format!(".barry/worktrees/{label}");
            let target = resolve(context.root, &raw)?;
            if target != resolve(context.root, ".")?.join(&raw)
                || std::fs::symlink_metadata(&target).is_ok_and(|m| m.is_symlink())
            {
                return Err(ToolError::new(
                    ErrorCode::PolicyDenied,
                    "worktrees cannot use redirected paths",
                ));
            }
            let branch = format!("barry/{label}");
            let path = target.to_string_lossy().into_owned();
            built = match name {
                "git_worktree_create" => vec![
                    "worktree".into(),
                    "add".into(),
                    "-b".into(),
                    branch,
                    path,
                    "HEAD".into(),
                ],
                "git_worktree_remove" => {
                    vec!["worktree".into(), "remove".into(), "--".into(), path]
                }
                "git_worktree_merge" => vec![
                    "merge".into(),
                    "--ff-only".into(),
                    format!("refs/heads/{branch}"),
                ],
                _ => {
                    if !target.join(".git").is_file() {
                        return Err(ToolError::new(
                            ErrorCode::ToolInvalidInput,
                            "linked checkout not found",
                        ));
                    }
                    vec![
                        "-C".into(),
                        path,
                        "diff".into(),
                        "--no-ext-diff".into(),
                        "--no-textconv".into(),
                        string_arg(input, "base_commit")?,
                        "--".into(),
                    ]
                }
            };
        }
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
                built.push(pathspec(context, &path)?);
            }
        }
        "git_branches" => {
            built = ["branch", "--all", "-vv", "--no-color"]
                .map(str::to_owned)
                .to_vec();
        }
        "git_tags" => {
            let limit = number_arg(input, "limit")?.unwrap_or(50).clamp(1, 200);
            built = vec![
                "for-each-ref".into(),
                "--sort=-creatordate".into(),
                format!("--count={limit}"),
                "--format=%(refname:short) %(objectname:short)".into(),
                "refs/tags".into(),
            ];
        }
        "git_worktrees" => {
            built = ["worktree", "list", "--porcelain"]
                .map(str::to_owned)
                .to_vec();
        }
        "git_stash_list" => built = ["stash", "list", "-n50"].map(str::to_owned).to_vec(),
        "git_diff_stat" => {
            built = vec![
                "diff".into(),
                "--stat".into(),
                "--no-ext-diff".into(),
                "--no-textconv".into(),
            ];
            if flag_arg(input, "staged") {
                built.push("--cached".into());
            }
        }
        "git_show" => {
            let revision = optional_string(input, "revision")?.unwrap_or_else(|| "HEAD".into());
            let revision = safe_name(&revision, "revision")?;
            if revision.contains("..") {
                return Err(ToolError::new(
                    ErrorCode::ToolInvalidInput,
                    "expected a single commit",
                ));
            }
            built = vec![
                "show".into(),
                "--stat".into(),
                "--no-ext-diff".into(),
                "--no-textconv".into(),
                format!("{revision}^{{commit}}"),
                "--".into(),
            ];
        }
        "git_blame" => {
            let raw = string_arg(input, "path")?;
            let path = resolve(context.root, &raw)?;
            crate::ignore_file::refuse(context.root, &path)?;
            let start = number_arg(input, "line")?.unwrap_or(1).max(1);
            let count = number_arg(input, "limit")?.unwrap_or(50).clamp(1, 200);
            built = vec![
                "blame".into(),
                "--no-textconv".into(),
                "-L".into(),
                format!("{start},+{count}"),
                "--".into(),
                pathspec(context, &raw)?,
            ];
        }
        "git_log" => {
            let limit = number_arg(input, "limit")?.unwrap_or(20).clamp(1, 200);
            built = vec![
                "log".to_owned(),
                "--oneline".to_owned(),
                format!("-n{limit}"),
            ];
            if let Some(range) = optional_string(input, "range")? {
                built.push(safe_range(&range, "range")?);
            }
            if let Some(path) = optional_string(input, "path")? {
                built.push("--".to_owned());
                built.push(pathspec(context, &path)?);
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
                    built.push(pathspec(context, raw)?);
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
            built = vec![
                "commit".to_owned(),
                "-m".to_owned(),
                crate::attribution::message(&message),
            ];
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
            let remote = optional_string(input, "remote")?;
            let branch = optional_string(input, "branch")?;
            if remote.is_some() || branch.is_some() {
                let remote = remote.unwrap_or_else(|| "origin".to_owned());
                built.push(safe_name(&remote, "remote")?);
            }
            if let Some(branch) = branch {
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

async fn captured(context: &ToolContext<'_>, argv: &[String]) -> Result<(i32, String), ToolError> {
    let captured = match crate::exec::run(context, "git", argv, GIT_ENV, TIMEOUT).await {
        Ok(captured) => captured,
        Err(crate::exec::Failure::Start(message)) => {
            return Err(ToolError::new(ErrorCode::ToolFailed, message));
        }
        Err(crate::exec::Failure::Stopped) => {
            return Err(ToolError::new(
                ErrorCode::Cancelled,
                "the git command was stopped",
            ));
        }
        Err(crate::exec::Failure::TimedOut) => {
            return Err(ToolError::new(
                ErrorCode::ToolTimeout,
                "git ran longer than 180 seconds and was stopped",
            ));
        }
    };
    let text = captured.text;
    let code = captured.code.unwrap_or(-1);
    if code != 0 && text.to_lowercase().contains("not a git repository") {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!(
                "{} is not a git repository; run git_init before using git tools",
                context.root.display()
            ),
        ));
    }
    Ok((code, text))
}

pub(crate) async fn capture(
    context: &ToolContext<'_>,
    argv: &[String],
    accepts: i32,
) -> Result<String, ToolError> {
    let (code, text) = captured(context, argv).await?;
    if (0..=accepts).contains(&code) {
        Ok(text)
    } else {
        Err(ToolError::new(
            ErrorCode::ToolFailed,
            format!("git failed with exit {code}\n{}", text.trim_end()),
        ))
    }
}

async fn execute(context: &ToolContext<'_>, argv: &[String]) -> Result<String, ToolError> {
    let (code, text) = captured(context, argv).await?;
    if code == 0 {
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
pub(crate) fn pathspec(context: &ToolContext<'_>, raw: &str) -> Result<String, ToolError> {
    let shown = relative(context.root, &resolve(context.root, raw)?);
    Ok(if shown.is_empty() {
        ".".to_owned()
    } else {
        shown
    })
}

pub(crate) fn safe_range(value: &str, what: &str) -> Result<String, ToolError> {
    let valid = !value.is_empty()
        && value.len() <= 200
        && !value.starts_with('-')
        && value.chars().all(|character| {
            character.is_alphanumeric()
                || matches!(
                    character,
                    '.' | '_' | '-' | '/' | '@' | '{' | '}' | '~' | '^' | '#' | '+' | '='
                )
        });
    if valid {
        Ok(value.to_owned())
    } else {
        Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("{what} is not a revision range git can use"),
        ))
    }
}

fn safe_name(value: &str, what: &str) -> Result<String, ToolError> {
    let valid = !value.is_empty()
        && value.len() <= 200
        && !value.starts_with('-')
        && value.chars().all(|character| {
            character.is_alphanumeric()
                || matches!(character, '.' | '_' | '-' | '/' | '#' | '+' | '=')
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

pub(crate) async fn review(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let base = safe_name(args["base"].as_str().unwrap_or("HEAD"), "base revision")?;
    let mut command = vec![
        "diff".into(),
        "--no-ext-diff".into(),
        "--no-textconv".into(),
        "--no-color".into(),
        "--relative".into(),
        "--unified=5".into(),
        base,
        "--".into(),
    ];
    if let Some(raw) = args["path"].as_str() {
        let path = resolve(context.root, raw)?;
        crate::ignore_file::refuse(context.root, &path)?;
        command.push(format!(":(literal){}", pathspec(context, raw)?));
    } else {
        command.push(".".into());
    }
    let diff = execute(context, &command).await?;
    Ok(format!(
        "Review tracked changes against the selected base. Untracked files are excluded. Verify each issue against the current source and tests.\n{diff}"
    ))
}
#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::{argv, run};
    use crate::{Shell, ToolContext};

    fn context(root: &Path) -> ToolContext<'_> {
        ToolContext {
            session: "test",
            scope: "test",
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
    fn a_root_path_is_the_whole_tree() {
        let root = std::env::temp_dir();
        let built = argv("git_add", &context(&root), &json!({ "paths": ["."] })).unwrap();
        assert_eq!(built, ["add", "--", "."]);
    }

    #[test]
    fn pull_with_only_a_branch_uses_origin() {
        let root = std::env::temp_dir();
        let built = argv("git_pull", &context(&root), &json!({ "branch": "main" })).unwrap();
        assert_eq!(built, ["pull", "origin", "main"]);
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
        assert_eq!(
            built[2],
            format!("fix: one thing\n\nand another\n\n{}", bh_process::COAUTHOR)
        );
    }

    #[test]
    fn push_defaults_to_origin() {
        let root = std::env::temp_dir();
        let built = argv("git_push", &context(&root), &json!({})).unwrap();
        assert_eq!(built, ["push", "origin"]);
    }

    #[tokio::test]
    async fn coauthor_is_scoped_to_barry_and_survives_amend() {
        if !crate::which("git") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .current_dir(root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        git(&["init", "-q"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.org"]);
        git(&["config", "commit.gpgsign", "false"]);
        git(&["commit", "--allow-empty", "-m", "ordinary"]);
        let log = || git(&["log", "-1", "--format=%B"]);
        assert_eq!(log().trim(), "ordinary");
        std::fs::write(root.join("file"), "one").unwrap();
        let ctx = context(root);
        run(
            "git_commit",
            &ctx,
            &json!({"add_all":true, "message":"fix: one"}),
        )
        .await
        .unwrap();
        assert_eq!(
            log().trim(),
            format!("fix: one\n\n{}", bh_process::COAUTHOR)
        );
        let command = r#"git commit --allow-empty -m "shell credit""#;
        crate::shell::run(&ctx, &json!({"command":command}))
            .await
            .unwrap();
        assert_eq!(
            log().trim(),
            format!("shell credit\n\n{}", bh_process::COAUTHOR)
        );
        let supported = git(&["help", "--config"]).contains("hook.<friendly-name>.event");
        if supported {
            for args in [
                &[
                    "commit",
                    "--no-verify",
                    "--allow-empty",
                    "-m",
                    "shell",
                    "-m",
                    "Co-authored-by: Ada <a@example.org>",
                ][..],
                &["commit", "--amend", "--allow-empty", "--no-edit"][..],
            ] {
                super::execute(
                    &ctx,
                    &args.iter().map(ToString::to_string).collect::<Vec<_>>(),
                )
                .await
                .unwrap();
                assert_eq!(
                    log().trim(),
                    format!(
                        "shell\n\nCo-authored-by: Ada <a@example.org>\n{}",
                        bh_process::COAUTHOR
                    )
                );
            }
        }
        git(&["commit", "--allow-empty", "-m", "outside"]);
        assert_eq!(log().trim(), "outside");
    }

    #[tokio::test]
    async fn non_ascii_file_names_are_not_quoted_and_a_remote_only_branch_can_be_checked_out() {
        if !crate::which("git") {
            return;
        }
        let base = std::env::temp_dir().join(format!("bh-git-unicode-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let origin = base.join("origin");
        let clone = base.join("clone");
        std::fs::create_dir_all(&origin).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
        };
        git(&origin, &["init", "-q", "-b", "main"]);
        std::fs::write(origin.join("a.txt"), "a").unwrap();
        git(&origin, &["add", "-A"]);
        git(&origin, &["commit", "-q", "-m", "one"]);
        git(&origin, &["branch", "feature"]);
        git(&origin, &["tag", "v1"]);
        for (tool, expected) in [
            ("git_branches", "feature"),
            ("git_show", "one"),
            ("git_tags", "v1"),
            ("git_worktrees", "main"),
            ("git_blame", "a"),
            ("git_diff_stat", ""),
            ("git_stash_list", ""),
        ] {
            let output = run(tool, &context(&origin), &json!({"path":"a.txt"}))
                .await
                .unwrap();
            assert!(output.contains(expected), "{tool}: {output}");
        }
        assert!(
            run("git_show", &context(&origin), &json!({"revision":"--help"}))
                .await
                .is_err()
        );
        git(&base, &["clone", "-q", origin.to_str().unwrap(), "clone"]);
        std::fs::write(clone.join("türkçe dosya.txt"), "x").unwrap();
        let status = run("git_status", &context(&clone), &json!({}))
            .await
            .unwrap();
        assert!(status.contains("türkçe dosya.txt"), "{status}");
        let switched = run(
            "git_checkout",
            &context(&clone),
            &json!({ "branch": "feature" }),
        )
        .await;
        assert!(switched.is_ok(), "{switched:?}");
        let missing = run(
            "git_checkout",
            &context(&clone),
            &json!({ "branch": "nowhere" }),
        )
        .await;
        assert!(missing.is_err());
        std::fs::remove_dir_all(base).ok();
    }

    #[tokio::test]
    async fn a_folder_that_is_not_a_repository_is_reported_clearly() {
        if !crate::which("git") {
            return;
        }
        let root = std::env::temp_dir().join(format!(
            "bh-git-nonrepo-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |value| value.as_nanos())
        ));
        std::fs::create_dir_all(&root).unwrap();
        let error = run("git_status", &context(&root), &json!({}))
            .await
            .unwrap_err();
        assert!(error.message.contains("not a git repository"), "{error:?}");
        std::fs::remove_dir_all(root).ok();
    }
    #[tokio::test]
    async fn linked_checkouts_keep_dirty_files_and_fast_forward_cleanly() {
        if !crate::which("git") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let ctx = context(root);
        let git = |cwd: &Path, argv: &[&str]| {
            let result = std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(argv)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        };
        git(root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join("a.txt"), "old").unwrap();
        git(root, &["add", "a.txt"]);
        git(root, &["commit", "-qm", "initial"]);
        let args = json!({"name":"test"});
        assert!(
            run("git_worktree_create", &ctx, &json!({"name":"../outside"}))
                .await
                .is_err()
        );
        run("git_worktree_create", &ctx, &args).await.unwrap();
        let checkout = root.join(".barry/worktrees/test");
        assert_eq!(
            super::linked_checkout(root, "test").unwrap(),
            crate::guard::plain(&checkout.canonicalize().unwrap())
        );
        std::fs::write(checkout.join("a.txt"), "new").unwrap();
        assert!(run("git_worktree_remove", &ctx, &args).await.is_err());
        assert!(
            run("git_worktree_diff", &ctx, &args)
                .await
                .unwrap()
                .contains("+new")
        );
        git(&checkout, &["commit", "-qam", "update"]);
        run("git_worktree_merge", &ctx, &args).await.unwrap();
        run("git_worktree_remove", &ctx, &args).await.unwrap();
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "new");
        assert!(!checkout.exists());
    }
}
