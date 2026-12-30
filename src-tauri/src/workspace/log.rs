use std::path::{Path, PathBuf};

use bh_types::ipc::ErrorEnvelope;
use serde::Serialize;
use tauri::State;

use super::{git, optional_git, parse_stats, project, text};
use crate::{commands::AppState, errors};

const PAGE: usize = 30;
const MAX_SKIP: usize = 100_000;
const MAX_QUERY: usize = 200;
const MAX_FILES: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoggedCommit {
    hash: String,
    subject: String,
    author: String,
    when: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    commits: Vec<LoggedCommit>,
    more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitFile {
    path: String,
    additions: Option<u64>,
    deletions: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitDetail {
    commit: LoggedCommit,
    body: String,
    files: Vec<CommitFile>,
    text: String,
    truncated: bool,
}

fn open(state: &AppState, session: &str) -> Result<PathBuf, ErrorEnvelope> {
    project(state, session)?
        .ok_or_else(|| errors::invalid_request("Choose a project first.", "workspace"))
}

#[tauri::command]
pub async fn workspace_history(
    state: State<'_, AppState>,
    session: String,
    skip: usize,
    query: String,
) -> Result<History, ErrorEnvelope> {
    history(&open(&state, &session)?, skip, &query)
        .await
        .map_err(|message| errors::invalid_request(&message, "workspace"))
}

#[tauri::command]
pub async fn workspace_commit(
    state: State<'_, AppState>,
    session: String,
    hash: String,
) -> Result<CommitDetail, ErrorEnvelope> {
    detail(&open(&state, &session)?, &hash)
        .await
        .map_err(|message| errors::invalid_request(&message, "workspace"))
}

fn is_hash(value: &str) -> bool {
    (4..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn commit_of(record: &str) -> Option<LoggedCommit> {
    let mut fields = record.trim_start().split('\u{1f}');
    Some(LoggedCommit {
        hash: fields.next().filter(|hash| !hash.is_empty())?.to_owned(),
        subject: fields.next()?.to_owned(),
        author: fields.next()?.to_owned(),
        when: fields.next()?.to_owned(),
    })
}

async fn history(root: &Path, skip: usize, query: &str) -> Result<History, String> {
    let empty = History {
        commits: Vec::new(),
        more: false,
    };
    if optional_git(root, &["rev-parse", "--verify", "HEAD"])
        .await
        .is_none()
    {
        return Ok(empty);
    }
    let query: String = query.trim().chars().take(MAX_QUERY).collect();
    let format = "--format=%h%x1f%s%x1f%an%x1f%cr";
    if is_hash(&query)
        && let Some(found) = optional_git(
            root,
            &[
                "show",
                "--no-patch",
                format,
                &format!("{query}^{{commit}}"),
                "--",
            ],
        )
        .await
        .as_deref()
        .and_then(commit_of)
    {
        return Ok(History {
            commits: if skip == 0 { vec![found] } else { Vec::new() },
            more: false,
        });
    }
    let count = format!("--max-count={}", PAGE + 1);
    let skip = format!("--skip={}", skip.min(MAX_SKIP));
    let wanted = format!("--grep={query}");
    let mut args = vec!["log", format, &count, &skip];
    if !query.is_empty() {
        args.extend(["--regexp-ignore-case", "--fixed-strings", &wanted]);
    }
    args.push("--");
    let output = git(root, &args).await?;
    if !output.success {
        return Err("The commit history could not be read.".to_owned());
    }
    let mut commits: Vec<LoggedCommit> = text(&output).lines().filter_map(commit_of).collect();
    let more = commits.len() > PAGE;
    commits.truncate(PAGE);
    Ok(History { commits, more })
}

async fn detail(root: &Path, hash: &str) -> Result<CommitDetail, String> {
    if !is_hash(hash) {
        return Err("That is not a commit.".to_owned());
    }
    let commit = format!("{hash}^{{commit}}");
    let about = git(
        root,
        &[
            "show",
            "--no-patch",
            "--format=%h%x1f%s%x1f%an%x1f%cr%x1f%b",
            &commit,
            "--",
        ],
    )
    .await?;
    let head = text(&about);
    let Some(found) = commit_of(&head).filter(|_| about.success) else {
        return Err("That commit is not in this repository.".to_owned());
    };
    let body = head
        .splitn(5, '\u{1f}')
        .nth(4)
        .unwrap_or_default()
        .trim()
        .to_owned();
    let shared = [
        "show",
        "--format=",
        "--diff-merges=first-parent",
        "--no-ext-diff",
        "--no-textconv",
    ];
    let numbers: Vec<&str> = shared
        .into_iter()
        .chain(["--numstat", "-z", &commit, "--"])
        .collect();
    let patch: Vec<&str> = shared
        .into_iter()
        .chain(["--patch", &commit, "--"])
        .collect();
    let (numbers, patch) = tokio::join!(git(root, &numbers), git(root, &patch));
    let (numbers, patch) = (numbers?, patch?);
    if !numbers.success || !patch.success {
        return Err("The changes of this commit could not be read.".to_owned());
    }
    let mut files: Vec<CommitFile> = parse_stats(&numbers.text)
        .into_iter()
        .map(|(path, (additions, deletions))| CommitFile {
            path,
            additions,
            deletions,
        })
        .collect();
    files.sort_by(|left, right| left.path.cmp(&right.path));
    let truncated = patch.truncated || numbers.truncated || files.len() > MAX_FILES;
    files.truncate(MAX_FILES);
    Ok(CommitDetail {
        commit: found,
        body,
        files,
        text: text(&patch),
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::{super::tests, detail, history};

    #[tokio::test]
    async fn history_is_paged_searched_and_opened() {
        let root = tests::repo();
        assert_eq!(history(&root, 0, "").await.unwrap().commits, []);
        for index in 0..33 {
            std::fs::write(root.join("a b.txt"), format!("line {index}\n")).unwrap();
            tests::git(&root, &["add", "."]);
            let subject = if index == 5 {
                "Fix [the] parser".to_owned()
            } else {
                format!("Change {index}")
            };
            tests::git(&root, &["commit", "-qm", &subject, "-m", "Why it changed"]);
        }
        let first = history(&root, 0, "").await.unwrap();
        assert_eq!((first.commits.len(), first.more), (30, true));
        assert_eq!(first.commits[0].subject, "Change 32");
        assert_eq!(first.commits[0].author, "Test User");
        let rest = history(&root, 30, "").await.unwrap();
        assert_eq!((rest.commits.len(), rest.more), (3, false));
        let found = history(&root, 0, "fix [THE]").await.unwrap().commits;
        assert_eq!(found.len(), 1);
        let hash = found[0].hash.clone();
        let named = history(&root, 0, &hash).await.unwrap().commits;
        assert_eq!(named.len(), 1);
        assert_eq!(
            (&named[0].hash, &named[0].subject),
            (&hash, &found[0].subject)
        );
        let opened = detail(&root, &hash).await.unwrap();
        assert_eq!(opened.body, "Why it changed");
        assert_eq!(opened.files[0].path, "a b.txt");
        assert_eq!(opened.files[0].additions, Some(1));
        assert!(opened.text.contains("+line 5"), "{}", opened.text);
        let missing = detail(&root, "deadbeef").await.unwrap_err();
        assert!(missing.contains("not in this repository"), "{missing}");
        assert!(detail(&root, "--output=x").await.is_err());
        std::fs::remove_dir_all(root).ok();
    }
}
