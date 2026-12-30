use std::{collections::HashSet, path::Path, process::Stdio, time::Duration};

use bh_types::ipc::ErrorEnvelope;
use serde::{Deserialize, Serialize};
use tauri::State;
use tokio::io::AsyncWriteExt;

use crate::{
    commands::AppState,
    errors,
    workspace::{self, WorkspaceOverview},
};

const LOCAL_LIMIT: Duration = Duration::from_mins(5);
const REMOTE_LIMIT: Duration = Duration::from_mins(3);
const MAX_MESSAGE: usize = 20_000;
const SHOWN_ERROR: usize = 1_200;

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Publish {
    Commit {
        message: String,
        paths: Vec<String>,
        branch: Option<String>,
    },
    Push,
    Pull,
    PullRequest {
        title: String,
        body: String,
        draft: bool,
    },
}

#[derive(Clone, Debug, Serialize)]
pub struct Published {
    pub overview: WorkspaceOverview,
    pub note: String,
    pub link: Option<String>,
}

#[tauri::command]
pub async fn workspace_publish(
    state: State<'_, AppState>,
    session: String,
    request: Publish,
) -> Result<Published, ErrorEnvelope> {
    let refused = |message: String| errors::invalid_request(&message, "workspace");
    if state.session_running(&session) {
        return Err(refused(
            "Barry is still working in this project. Wait until it finishes.".to_owned(),
        ));
    }
    let project = workspace::project(&state, &session)?
        .ok_or_else(|| refused("Choose a project first.".to_owned()))?;
    let (note, link) = publish(&project, request).await.map_err(refused)?;
    let overview = workspace::overview(Some(project)).await.map_err(refused)?;
    Ok(Published {
        overview,
        note,
        link,
    })
}

async fn run(
    program: &str,
    root: &Path,
    args: &[&str],
    input: Option<&str>,
    limit: Duration,
) -> Result<String, String> {
    let mut command = tokio::process::Command::new(program);
    bh_process::quiet(&mut command)
        .current_dir(root)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_EDITOR", "true")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|_| format!("{program} could not be started. Check that it is installed."))?;
    let mut stdin = child.stdin.take();
    let output = tokio::time::timeout(limit, async move {
        if let (Some(pipe), Some(text)) = (&mut stdin, input) {
            pipe.write_all(text.as_bytes()).await?;
        }
        drop(stdin);
        child.wait_with_output().await
    })
    .await
    .map_err(|_| format!("{program} took too long and was stopped."))?
    .map_err(|error| error.to_string())?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if output.status.success() {
        return Ok(text);
    }
    let problem = String::from_utf8_lossy(&output.stderr);
    let problem = if problem.trim().is_empty() {
        text
    } else {
        problem.trim().to_owned()
    };
    Err(shortened(&bh_provider::redact_secrets(&problem)))
}

fn shortened(text: &str) -> String {
    let skip = text.chars().count().saturating_sub(SHOWN_ERROR);
    let end: String = text.chars().skip(skip).collect();
    if end.is_empty() {
        "The command failed without an explanation.".to_owned()
    } else {
        end
    }
}

async fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    run("git", root, args, None, LOCAL_LIMIT).await
}

async fn publish(project: &Path, request: Publish) -> Result<(String, Option<String>), String> {
    match request {
        Publish::Commit {
            message,
            paths,
            branch,
        } => commit(project, &message, &paths, branch.as_deref())
            .await
            .map(|note| (note, None)),
        Publish::Push => push(project).await.map(|note| (note, None)),
        Publish::Pull => {
            run("git", project, &["pull", "--ff-only"], None, REMOTE_LIMIT).await?;
            Ok(("The branch is up to date.".to_owned(), None))
        }
        Publish::PullRequest { title, body, draft } => {
            pull_request(project, title.trim(), &body, draft).await
        }
    }
}

async fn commit(
    project: &Path,
    message: &str,
    paths: &[String],
    branch: Option<&str>,
) -> Result<String, String> {
    let message = message.trim();
    if message.is_empty() || message.len() > MAX_MESSAGE {
        return Err("Write a commit message first.".to_owned());
    }
    let (root, files) = workspace::changes(project).await?;
    let chosen: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let picked: Vec<&workspace::FileChange> = files
        .iter()
        .filter(|file| chosen.contains(file.path.as_str()))
        .collect();
    if picked.is_empty() || picked.len() != chosen.len() {
        return Err(
            "The list of changes is out of date. Refresh and choose the files again.".to_owned(),
        );
    }
    if let Some(file) = picked.iter().find(|file| file.status == "conflict") {
        return Err(format!("{} still has a conflict.", file.path));
    }
    if let Some(branch) = branch.map(str::trim).filter(|branch| !branch.is_empty()) {
        if branch.starts_with('-') {
            return Err("That branch name is not allowed.".to_owned());
        }
        git(&root, &["switch", "-c", branch]).await?;
    }
    let targets: Vec<&str> = picked
        .iter()
        .flat_map(|file| std::iter::once(file.path.as_str()).chain(file.old_path.as_deref()))
        .collect();
    for part in targets.chunks(100) {
        let mut args = vec!["add", "-A", "--"];
        args.extend(part);
        let present: Vec<&str> = part
            .iter()
            .copied()
            .filter(|path| root.join(path).symlink_metadata().is_ok())
            .collect();
        if present.len() == part.len() {
            git(&root, &args).await?;
        } else {
            for path in part {
                git(&root, &["add", "-A", "--ignore-errors", "--", path])
                    .await
                    .ok();
            }
        }
    }
    let staged = git(
        &root,
        &["diff", "--cached", "--name-only", "--no-renames", "-z"],
    )
    .await?;
    let others: Vec<&str> = staged
        .split('\0')
        .filter(|path| !path.is_empty() && !targets.contains(path))
        .collect();
    let list = targets.join("\0");
    let folder = tempfile::tempdir().map_err(|error| error.to_string())?;
    let list_file = folder.path().join("files");
    std::fs::write(&list_file, list).map_err(|error| error.to_string())?;
    let from = format!("--pathspec-from-file={}", list_file.display());
    let mut args = vec!["commit", "-F", "-"];
    if !others.is_empty() {
        args.extend(["--only", from.as_str(), "--pathspec-file-nul"]);
    }
    run("git", &root, &args, Some(message), LOCAL_LIMIT).await?;
    let hash = git(&root, &["rev-parse", "--short", "HEAD"]).await?;
    let count = picked.len();
    Ok(format!(
        "Committed {count} {} as {hash}.",
        if count == 1 { "file" } else { "files" }
    ))
}

async fn push(project: &Path) -> Result<String, String> {
    let branch = git(project, &["branch", "--show-current"]).await?;
    if branch.is_empty() {
        return Err("Switch to a branch first.".to_owned());
    }
    let key = |name: &str| format!("branch.{branch}.{name}");
    let remote = git(project, &["config", "--get", &key("remote")])
        .await
        .ok();
    let target = git(project, &["config", "--get", &key("merge")]).await.ok();
    let (remote, target) = if let (Some(remote), Some(target)) = (remote, target) {
        (remote, target)
    } else {
        let remotes = git(project, &["remote"]).await?;
        let remote = remotes
            .lines()
            .find(|name| *name == "origin")
            .or_else(|| remotes.lines().next())
            .ok_or("This repository has no remote to push to.")?;
        (remote.to_owned(), format!("refs/heads/{branch}"))
    };
    let refs = format!("refs/heads/{branch}:{target}");
    run(
        "git",
        project,
        &["push", "-u", "--", &remote, &refs],
        None,
        REMOTE_LIMIT,
    )
    .await?;
    Ok(format!("Pushed {branch} to {remote}."))
}

async fn pull_request(
    project: &Path,
    title: &str,
    body: &str,
    draft: bool,
) -> Result<(String, Option<String>), String> {
    if title.is_empty() || body.len() > MAX_MESSAGE {
        return Err("Write a title first.".to_owned());
    }
    let state = workspace::overview(Some(project.to_owned())).await?;
    if state.upstream.is_none() || state.ahead.is_some_and(|ahead| ahead > 0) {
        return Err("Push the branch first.".to_owned());
    }
    let branch = state.branch.unwrap_or_default();
    if bh_tools::which("gh") {
        let title = format!("--title={title}");
        let mut args = vec!["pr", "create", title.as_str(), "--body-file", "-"];
        if draft {
            args.push("--draft");
        }
        let answer = run("gh", project, &args, Some(body), REMOTE_LIMIT).await?;
        let link = answer
            .lines()
            .rev()
            .find(|line| line.starts_with("https://"))
            .map(str::to_owned);
        return Ok(("The pull request is open.".to_owned(), link));
    }
    let base = state
        .github_url
        .ok_or("Pull requests can be opened for GitHub repositories only.")?;
    let link = reqwest::Url::parse_with_params(
        &format!("{base}/compare/{}", urlencoding::encode(&branch)),
        [("expand", "1"), ("title", title), ("body", body)],
    )
    .map_err(|error| error.to_string())?;
    Ok((
        "The GitHub CLI is not installed. Finish the pull request in the browser.".to_owned(),
        Some(link.to_string()),
    ))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Publish, commit, publish, pull_request, push};

    async fn git(root: &Path, args: &[&str]) -> String {
        super::git(root, args).await.unwrap()
    }

    async fn repo() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        git(root, &["init", "-q", "-b", "main"]).await;
        for (key, value) in [
            ("user.name", "Test User"),
            ("user.email", "test@example.invalid"),
            ("core.autocrlf", "false"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", "none"),
        ] {
            git(root, &["config", key, value]).await;
        }
        for name in ["a.txt", "b.txt", "c.txt", "old.txt"] {
            std::fs::write(root.join(name), format!("{name}\none\ntwo\nthree\n")).unwrap();
        }
        git(root, &["add", "."]).await;
        git(root, &["commit", "-qm", "start"]).await;
        folder
    }

    fn paths(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[tokio::test]
    async fn only_the_chosen_files_are_committed() {
        let folder = repo().await;
        let root = folder.path();
        std::fs::write(root.join("a.txt"), "changed").unwrap();
        std::fs::write(root.join("b.txt"), "staged by hand").unwrap();
        git(root, &["add", "b.txt"]).await;
        std::fs::remove_file(root.join("c.txt")).unwrap();
        git(root, &["mv", "old.txt", "new name.txt"]).await;
        std::fs::write(root.join("fresh [1].txt"), "new").unwrap();
        let note = commit(
            root,
            "Change things\n\nWith a body",
            &paths(&["a.txt", "c.txt", "new name.txt", "fresh [1].txt"]),
            Some("feature/one"),
        )
        .await
        .unwrap();
        assert!(note.starts_with("Committed 4 files as "), "{note}");
        assert_eq!(
            git(root, &["branch", "--show-current"]).await,
            "feature/one"
        );
        assert_eq!(
            git(root, &["log", "-1", "--format=%s"]).await,
            "Change things"
        );
        assert_eq!(git(root, &["status", "--porcelain"]).await, "M  b.txt");
        let left = commit(root, "Rest", &paths(&["b.txt"]), None)
            .await
            .unwrap();
        assert!(left.starts_with("Committed 1 file as "), "{left}");
        assert_eq!(git(root, &["status", "--porcelain"]).await, "");
    }

    #[tokio::test]
    async fn a_commit_without_a_message_or_with_unknown_files_is_refused() {
        let folder = repo().await;
        let root = folder.path();
        std::fs::write(root.join("a.txt"), "changed").unwrap();
        assert!(commit(root, "  ", &paths(&["a.txt"]), None).await.is_err());
        assert!(commit(root, "x", &paths(&["b.txt"]), None).await.is_err());
        assert!(commit(root, "x", &[], None).await.is_err());
        assert!(
            commit(root, "x", &paths(&["a.txt"]), Some("--orphan"))
                .await
                .is_err()
        );
        assert_eq!(git(root, &["log", "--oneline"]).await.lines().count(), 1);
    }

    #[tokio::test]
    async fn a_branch_is_pushed_pulled_and_never_forced() {
        let folder = repo().await;
        let root = folder.path();
        assert!(push(root).await.unwrap_err().contains("no remote"));
        let remote = tempfile::tempdir().unwrap();
        git(remote.path(), &["init", "-q", "--bare", "-b", "main"]).await;
        let address = remote.path().display().to_string();
        git(root, &["remote", "add", "origin", &address]).await;
        assert_eq!(push(root).await.unwrap(), "Pushed main to origin.");
        assert_eq!(
            git(root, &["rev-parse", "--abbrev-ref", "@{upstream}"]).await,
            "origin/main"
        );
        let other = tempfile::tempdir().unwrap();
        git(other.path(), &["clone", "-q", &address, "."]).await;
        for (key, value) in [("user.name", "Other"), ("user.email", "o@example.invalid")] {
            git(other.path(), &["config", key, value]).await;
        }
        git(
            other.path(),
            &["commit", "-q", "--allow-empty", "-m", "theirs"],
        )
        .await;
        push(other.path()).await.unwrap();
        publish(root, Publish::Pull).await.unwrap();
        assert_eq!(git(root, &["log", "-1", "--format=%s"]).await, "theirs");
        git(
            other.path(),
            &["commit", "-q", "--allow-empty", "-m", "more"],
        )
        .await;
        push(other.path()).await.unwrap();
        git(root, &["commit", "-q", "--allow-empty", "-m", "mine"]).await;
        assert!(push(root).await.is_err());
        assert!(publish(root, Publish::Pull).await.is_err());
        assert!(
            pull_request(root, "Title", "", false)
                .await
                .unwrap_err()
                .contains("Push")
        );
    }
}
