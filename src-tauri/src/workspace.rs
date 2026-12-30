use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use bh_types::ipc::ErrorEnvelope;
use serde::Serialize;
use tauri::State;
use tokio::io::AsyncReadExt;

use crate::{commands::AppState, errors};

pub mod log;

const OUTPUT_LIMIT: usize = 1024 * 1024;
const MAX_FILES: usize = 2000;
const MAX_BRANCHES: usize = 100;
const MAX_REMOTES: usize = 12;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    pub(crate) path: String,
    pub(crate) old_path: Option<String>,
    pub(crate) status: String,
    staged: bool,
    additions: Option<u64>,
    deletions: Option<u64>,
    binary: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    hash: String,
    subject: String,
    when: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Branch {
    name: String,
    current: bool,
    upstream: Option<String>,
    when: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Remote {
    name: String,
    url: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceOverview {
    project: Option<String>,
    path: Option<String>,
    repository: bool,
    pub(crate) branch: Option<String>,
    pub(crate) upstream: Option<String>,
    github: Option<String>,
    pub(crate) github_url: Option<String>,
    pub(crate) ahead: Option<u64>,
    behind: Option<u64>,
    branches: Vec<Branch>,
    remotes: Vec<Remote>,
    files: Vec<FileChange>,
    commits: Vec<Commit>,
    incomplete: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDiff {
    text: String,
    truncated: bool,
}

pub(crate) fn project(state: &AppState, session: &str) -> Result<Option<PathBuf>, ErrorEnvelope> {
    let store = state.history().ok_or_else(|| {
        errors::invalid_request("The conversation could not be opened.", "workspace")
    })?;
    let view = store.view(session).map_err(|_| {
        errors::invalid_request("The conversation could not be opened.", "workspace")
    })?;
    let Some(id) = view.and_then(|view| view.project) else {
        return Ok(None);
    };
    let settings = state.readable_settings()?;
    let Some(entry) = settings.projects.iter().find(|entry| entry.id == id) else {
        return Ok(None);
    };
    let path = PathBuf::from(&entry.path);
    if !path.is_dir() {
        return Err(errors::invalid_request(
            "The project folder is unavailable.",
            "workspace",
        ));
    }
    Ok(Some(path))
}

#[tauri::command]
pub async fn workspace_overview(
    state: State<'_, AppState>,
    session: String,
) -> Result<WorkspaceOverview, ErrorEnvelope> {
    let root = project(&state, &session)?;
    overview(root)
        .await
        .map_err(|message| errors::invalid_request(&message, "workspace"))
}

#[tauri::command]
pub async fn workspace_diff(
    state: State<'_, AppState>,
    session: String,
    path: String,
) -> Result<WorkspaceDiff, ErrorEnvelope> {
    let root = project(&state, &session)?
        .ok_or_else(|| errors::invalid_request("Choose a project first.", "workspace"))?;
    diff(&root, &path)
        .await
        .map_err(|message| errors::invalid_request(&message, "workspace"))
}

#[tauri::command]
pub async fn workspace_checkout(
    state: State<'_, AppState>,
    session: String,
    branch: String,
) -> Result<WorkspaceOverview, ErrorEnvelope> {
    let root = project(&state, &session)?
        .ok_or_else(|| errors::invalid_request("Choose a project first.", "workspace"))?;
    let invalid = |message: &str| errors::invalid_request(message, "workspace");
    let known = optional_git(&root, &["branch", "--format=%(refname:short)"])
        .await
        .unwrap_or_default();
    if !known.lines().any(|name| name == branch) {
        return Err(invalid("That branch does not exist."));
    }
    let switched = git(&root, &["switch", "--", &branch])
        .await
        .map_err(|message| invalid(&message))?;
    if !switched.success {
        return Err(invalid(
            "The branch could not be switched. Commit or stash your changes first.",
        ));
    }
    overview(Some(root))
        .await
        .map_err(|message| invalid(&message))
}

struct Output {
    text: Vec<u8>,
    success: bool,
    truncated: bool,
}

async fn git(root: &Path, args: &[&str]) -> Result<Output, String> {
    let mut command = tokio::process::Command::new("git");
    bh_process::quiet(&mut command)
        .current_dir(root)
        .arg("--literal-pathspecs")
        .args(["-c", "core.quotepath=false", "-c", "color.ui=false"])
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_EXTERNAL_DIFF")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|_| "Git could not be started. Check that Git is installed.".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Git output could not be read.".to_owned())?;
    tokio::time::timeout(Duration::from_secs(15), async move {
        let mut text = Vec::new();
        stdout
            .take((OUTPUT_LIMIT + 1) as u64)
            .read_to_end(&mut text)
            .await
            .map_err(|_| "Git output could not be read.".to_owned())?;
        let truncated = text.len() > OUTPUT_LIMIT;
        if truncated {
            text.truncate(OUTPUT_LIMIT);
            let _ = child.kill().await;
        }
        let status = child
            .wait()
            .await
            .map_err(|_| "Git could not finish.".to_owned())?;
        Ok(Output {
            text,
            success: status.success() || truncated,
            truncated,
        })
    })
    .await
    .map_err(|_| "Git took too long to respond.".to_owned())?
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.text).trim().to_owned()
}

async fn optional_git(root: &Path, args: &[&str]) -> Option<String> {
    let output = git(root, args).await.ok()?;
    (output.success && !output.truncated)
        .then(|| text(&output))
        .filter(|value| !value.is_empty())
}

#[allow(clippy::too_many_lines)]
pub(crate) async fn overview(project: Option<PathBuf>) -> Result<WorkspaceOverview, String> {
    let Some(project) = project else {
        return Ok(WorkspaceOverview {
            project: None,
            path: None,
            repository: false,
            branch: None,
            upstream: None,
            github: None,
            github_url: None,
            ahead: None,
            behind: None,
            branches: Vec::new(),
            remotes: Vec::new(),
            files: Vec::new(),
            commits: Vec::new(),
            incomplete: false,
        });
    };
    let project_name = project.file_name().map_or_else(
        || project.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let mut result = WorkspaceOverview {
        project: Some(project_name),
        path: Some(project.display().to_string()),
        repository: false,
        branch: None,
        upstream: None,
        github: None,
        github_url: None,
        ahead: None,
        behind: None,
        branches: Vec::new(),
        remotes: Vec::new(),
        files: Vec::new(),
        commits: Vec::new(),
        incomplete: false,
    };
    let root_output = git(&project, &["rev-parse", "--show-toplevel"]).await?;
    if !root_output.success {
        if project
            .ancestors()
            .any(|directory| directory.join(".git").exists())
        {
            return Err("This Git repository could not be opened.".into());
        }
        return Ok(result);
    }
    if root_output.truncated || root_output.text.is_empty() {
        return Err("The repository folder could not be read.".into());
    }
    let root = PathBuf::from(text(&root_output));
    let scope = project_scope(&project, &root)?;
    result.repository = true;
    result.branch = optional_git(&root, &["branch", "--show-current"])
        .await
        .or_else(|| Some("Detached HEAD".into()));
    result.upstream = optional_git(
        &root,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
    )
    .await;
    if let Some(list) = optional_git(
        &root,
        &[
            "branch",
            "--format=%(HEAD)%09%(refname:short)%09%(upstream:short)%09%(committerdate:relative)",
            "--sort=-committerdate",
        ],
    )
    .await
    {
        result.branches = parse_branches(&list);
    }
    if let Some(list) = optional_git(&root, &["remote"]).await {
        let mut names: Vec<_> = list.lines().collect();
        names.sort_by_key(|name| *name != "origin");
        for remote in names.into_iter().take(MAX_REMOTES) {
            let Some(value) = optional_git(&root, &["remote", "get-url", remote]).await else {
                continue;
            };
            if result.github.is_none()
                && let Some((name, url)) = github_remote(&value)
            {
                result.github = Some(name);
                result.github_url = Some(url);
            }
            result.remotes.push(Remote {
                name: remote.to_owned(),
                url: sanitize_remote(&value),
            });
        }
    }
    if let Some(counts) = optional_git(
        &root,
        &["rev-list", "--left-right", "--count", "@{upstream}...HEAD"],
    )
    .await
    {
        let mut parts = counts.split_whitespace();
        result.behind = parts.next().and_then(|value| value.parse().ok());
        result.ahead = parts.next().and_then(|value| value.parse().ok());
    }
    if let Some(log) = optional_git(&root, &["log", "-8", "--format=%h%x09%s%x09%cr"]).await {
        result.commits = log
            .lines()
            .filter_map(|line| {
                let mut fields = line.splitn(3, '\t');
                Some(Commit {
                    hash: fields.next()?.to_owned(),
                    subject: fields.next()?.to_owned(),
                    when: fields.next()?.to_owned(),
                })
            })
            .collect();
    }
    let mut status_args = vec![
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--",
    ];
    if let Some(path) = scope.as_deref() {
        status_args.push(path);
    }
    let status = git(&root, &status_args).await?;
    if !status.success {
        return Err("The repository status could not be read.".into());
    }
    let (mut files, incomplete) = parse_status(&status.text);
    result.incomplete = status.truncated || incomplete;
    let base = if optional_git(&root, &["rev-parse", "--verify", "HEAD"])
        .await
        .is_some()
    {
        Some("HEAD")
    } else {
        None
    };
    let mut args = if base.is_some() {
        vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--numstat",
            "-z",
            "HEAD",
            "--",
        ]
    } else {
        vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--numstat",
            "-z",
            "--cached",
            "--",
        ]
    };
    if let Some(path) = scope.as_deref() {
        args.push(path);
    }
    let numbers = git(&root, &args).await?;
    if numbers.success {
        let mut stats_map = parse_stats(&numbers.text);
        if base.is_none() {
            let mut working_args = vec![
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--numstat",
                "-z",
                "--",
            ];
            if let Some(path) = scope.as_deref() {
                working_args.push(path);
            }
            let working = git(&root, &working_args).await?;
            result.incomplete |= working.truncated || !working.success;
            for (path, (add, del)) in parse_stats(&working.text) {
                stats_map
                    .entry(path)
                    .and_modify(|(old_add, old_del)| {
                        *old_add = old_add
                            .zip(add)
                            .map(|(left, right)| left.saturating_add(right));
                        *old_del = old_del
                            .zip(del)
                            .map(|(left, right)| left.saturating_add(right));
                    })
                    .or_insert((add, del));
            }
        }
        for file in &mut files {
            if let Some((add, del)) = stats_map.get(&file.path) {
                file.additions = *add;
                file.deletions = *del;
                file.binary = add.is_none() || del.is_none();
            }
        }
    }
    result.incomplete |= numbers.truncated;
    let local_root = root.clone();
    let allowed_root = project.clone();
    result.files = tokio::task::spawn_blocking(move || {
        for file in &mut files {
            if file.status == "untracked"
                && let Some(contents) = safe_file(&local_root, &allowed_root, &file.path)
            {
                file.additions = Some(contents.lines().count() as u64);
                file.deletions = Some(0);
            }
        }
        files
    })
    .await
    .map_err(|_| "The project could not be read.".to_owned())?;
    Ok(result)
}

fn github_remote(raw: &str) -> Option<(String, String)> {
    let Some(path) = raw.strip_prefix("git@github.com:") else {
        let url = reqwest::Url::parse(raw).ok()?;
        if !matches!(url.scheme(), "https" | "ssh" | "git")
            || url.host_str()? != "github.com"
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        return github_path(url.path().trim_start_matches('/'));
    };
    github_path(path)
}

fn github_path(path: &str) -> Option<(String, String)> {
    let path = path
        .trim_end_matches('/')
        .strip_suffix(".git")
        .unwrap_or(path.trim_end_matches('/'));
    let mut parts = path.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if parts.next().is_some()
        || owner.is_empty()
        || repo.is_empty()
        || !owner
            .chars()
            .chain(repo.chars())
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return None;
    }
    let name = format!("{owner}/{repo}");
    Some((name.clone(), format!("https://github.com/{name}")))
}

fn parse_branches(text: &str) -> Vec<Branch> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            let (current, rest) = match fields.first().map(|field| field.trim()) {
                Some("*") => (true, &fields[1..]),
                Some("") => (false, &fields[1..]),
                _ => (false, &fields[..]),
            };
            let name = rest.first()?.trim();
            if name.is_empty() {
                return None;
            }
            Some(Branch {
                name: name.to_owned(),
                current,
                upstream: rest
                    .get(1)
                    .filter(|value| !value.is_empty())
                    .map(|value| (*value).to_owned()),
                when: rest
                    .get(2)
                    .filter(|value| !value.is_empty())
                    .map(|value| (*value).to_owned()),
            })
        })
        .take(MAX_BRANCHES)
        .collect()
}

fn sanitize_remote(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(url) = reqwest::Url::parse(raw) {
        if !matches!(url.scheme(), "https" | "ssh" | "git") {
            return None;
        }
        let host = url.host_str()?;
        let mut clean = format!("{}://{host}", url.scheme());
        if let Some(port) = url.port() {
            clean.push(':');
            clean.push_str(&port.to_string());
        }
        clean.push_str(url.path());
        return Some(clean);
    }
    let (_, rest) = raw.split_once('@')?;
    let (host, path) = rest.split_once(':')?;
    if host.is_empty() || path.is_empty() {
        return None;
    }
    Some(format!("{host}:{path}"))
}

fn parse_status(bytes: &[u8]) -> (Vec<FileChange>, bool) {
    let mut parts = bytes
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty());
    let mut files = Vec::new();
    let mut incomplete = false;
    while let Some(record) = parts.next() {
        if record.len() < 4 {
            incomplete = true;
            break;
        }
        let x = record[0];
        let y = record[1];
        let path = String::from_utf8_lossy(&record[3..]).into_owned();
        let old_path = if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            if let Some(old) = parts.next() {
                Some(String::from_utf8_lossy(old).into_owned())
            } else {
                incomplete = true;
                break;
            }
        } else {
            None
        };
        let status = if x == b'?' {
            "untracked"
        } else if x == b'U' || y == b'U' || (x == b'A' && y == b'A') || (x == b'D' && y == b'D') {
            "conflict"
        } else if x == b'D' || y == b'D' {
            "deleted"
        } else if x == b'R' || y == b'R' {
            "renamed"
        } else if x == b'A' || y == b'A' {
            "added"
        } else {
            "modified"
        };
        files.push(FileChange {
            path,
            old_path,
            status: status.into(),
            staged: x != b' ' && x != b'?',
            additions: None,
            deletions: None,
            binary: false,
        });
        if files.len() == MAX_FILES {
            incomplete = parts.next().is_some();
            break;
        }
    }
    (files, incomplete)
}

fn parse_stats(bytes: &[u8]) -> HashMap<String, (Option<u64>, Option<u64>)> {
    let mut result = HashMap::new();
    let mut parts = bytes
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty());
    while let Some(record) = parts.next() {
        let mut columns = record.splitn(3, |byte| *byte == b'\t');
        let (Some(add), Some(del), Some(path)) = (columns.next(), columns.next(), columns.next())
        else {
            continue;
        };
        let name = if path.is_empty() {
            let _ = parts.next();
            let Some(new) = parts.next() else { break };
            new
        } else {
            path
        };
        let number = |value: &[u8]| {
            std::str::from_utf8(value)
                .ok()
                .and_then(|value| value.parse().ok())
        };
        result.insert(
            String::from_utf8_lossy(name).into_owned(),
            (number(add), number(del)),
        );
    }
    result
}

fn project_scope(project: &Path, root: &Path) -> Result<Option<String>, String> {
    let project = project
        .canonicalize()
        .map_err(|_| "The project folder could not be opened.".to_owned())?;
    let root = root
        .canonicalize()
        .map_err(|_| "The repository folder could not be opened.".to_owned())?;
    let relative = project
        .strip_prefix(root)
        .map_err(|_| "The project is outside the repository.".to_owned())?;
    if relative.as_os_str().is_empty() {
        return Ok(None);
    }
    Ok(Some(relative.to_string_lossy().replace('\\', "/")))
}

fn safe_file(root: &Path, allowed: &Path, path: &str) -> Option<String> {
    let relative = Path::new(path);
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return None;
    }
    let target = root.join(relative);
    if !std::fs::symlink_metadata(&target)
        .ok()?
        .file_type()
        .is_file()
    {
        return None;
    }
    let canonical = target.canonicalize().ok()?;
    if !canonical.starts_with(allowed.canonicalize().ok()?)
        || std::fs::metadata(&canonical).ok()?.len() > OUTPUT_LIMIT as u64
    {
        return None;
    }
    let bytes = std::fs::read(canonical).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

async fn repository(project: &Path) -> Result<(PathBuf, Option<String>), String> {
    let root = optional_git(project, &["rev-parse", "--show-toplevel"])
        .await
        .ok_or_else(|| "This project is not a Git repository.".to_owned())?;
    let root = PathBuf::from(root);
    let scope = project_scope(project, &root)?;
    Ok((root, scope))
}

pub(crate) async fn changes(project: &Path) -> Result<(PathBuf, Vec<FileChange>), String> {
    let (root, scope) = repository(project).await?;
    let mut status_args = vec![
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--",
    ];
    if let Some(path) = scope.as_deref() {
        status_args.push(path);
    }
    let status = git(&root, &status_args).await?;
    if !status.success || status.truncated {
        return Err("The changed files could not be checked. Refresh and try again.".into());
    }
    let (files, incomplete) = parse_status(&status.text);
    if incomplete {
        return Err("There are too many changed files to read safely.".into());
    }
    Ok((root, files))
}

#[allow(clippy::too_many_lines)]
async fn diff(project: &Path, path: &str) -> Result<WorkspaceDiff, String> {
    let (root, files) = changes(project).await?;
    let scope = project_scope(project, &root)?;
    let file = files.iter().find(|file| file.path == path).ok_or_else(|| {
        "This file is no longer in the list of changes. Refresh and try again.".to_owned()
    })?;
    if file.status == "untracked" {
        let root = root.clone();
        let allowed = project.to_owned();
        let path = path.to_owned();
        let contents = tokio::task::spawn_blocking(move || safe_file(&root, &allowed, &path))
            .await
            .map_err(|_| "The file could not be opened.".to_owned())?;
        return Ok(WorkspaceDiff {
            text: contents.map_or_else(
                || "This file is binary, too large, or cannot be opened safely.".into(),
                |text| format!("New file\n\n{text}"),
            ),
            truncated: false,
        });
    }
    let has_head = optional_git(&root, &["rev-parse", "--verify", "HEAD"])
        .await
        .is_some();
    let mut args = if has_head {
        vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "HEAD",
            "--",
        ]
    } else {
        vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--cached",
            "--",
        ]
    };
    if let Some(old) = file.old_path.as_deref()
        && scope
            .as_deref()
            .is_none_or(|prefix| Path::new(old).starts_with(Path::new(prefix)))
    {
        args.push(old);
    }
    args.push(path);
    let output = git(&root, &args).await?;
    if !output.success {
        return Err("The diff could not be loaded.".into());
    }
    let mut content = output.text;
    let mut truncated = output.truncated;
    if !has_head {
        let working = git(
            &root,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--",
                path,
            ],
        )
        .await?;
        if working.success && !working.text.is_empty() {
            content.extend_from_slice(b"\nWorking tree changes:\n");
            content.extend_from_slice(&working.text);
        }
        truncated |= working.truncated;
    }
    Ok(WorkspaceDiff {
        text: if content.is_empty() {
            "No text diff is available for this file.".into()
        } else {
            String::from_utf8_lossy(&content).into_owned()
        },
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use std::{
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
    };

    fn scratch() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "bh-workspace-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    pub(super) fn git(root: &Path, args: &[&str]) {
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
    }

    pub(super) fn repo() -> PathBuf {
        let root = scratch();
        git(&root, &["init", "-q"]);
        git(&root, &["config", "user.name", "Test User"]);
        git(&root, &["config", "user.email", "test@example.invalid"]);
        git(&root, &["config", "core.autocrlf", "false"]);
        let excludes = root.join(".git").join("test-no-excludes");
        std::fs::write(&excludes, "").unwrap();
        let excludes = excludes.to_string_lossy().into_owned();
        git(&root, &["config", "core.excludesFile", &excludes]);
        root
    }

    #[test]
    fn github_urls_are_sanitized_and_non_github_remotes_are_ignored() {
        assert_eq!(
            super::github_remote("git@github.com:owner/repo.git")
                .unwrap()
                .0,
            "owner/repo"
        );
        let (_, url) =
            super::github_remote("https://secret:password@github.com/owner/repo.git").unwrap();
        assert_eq!(url, "https://github.com/owner/repo");
        assert!(super::github_remote("https://example.com/owner/repo").is_none());
        assert!(super::github_remote("https://github.com/owner/repo/extra").is_none());
    }

    #[test]
    fn parses_renames_and_binary_statistics() {
        let (files, incomplete) = super::parse_status(b"R  new name.rs\0old name.rs\0?? new.txt\0");
        assert!(!incomplete);
        assert_eq!(files[0].path, "new name.rs");
        assert_eq!(files[0].old_path.as_deref(), Some("old name.rs"));
        assert_eq!(files[1].status, "untracked");
        let stats = super::parse_stats(b"2\t1\t\0old name.rs\0new name.rs\0-\t-\timage.png\0");
        assert_eq!(stats["new name.rs"], (Some(2), Some(1)));
        assert_eq!(stats["image.png"], (None, None));
    }

    #[test]
    fn parses_branches_and_hides_remote_credentials() {
        let branches =
            super::parse_branches("*\tmain\torigin/main\t2 hours ago\n \tfeature\t\t3 days ago\n");
        assert!(branches[0].current);
        assert_eq!(branches[0].name, "main");
        assert_eq!(branches[0].upstream.as_deref(), Some("origin/main"));
        assert!(!branches[1].current);
        assert!(branches[1].upstream.is_none());
        let trimmed =
            super::parse_branches("feature\t\t3 days ago\n*\tmain\torigin/main\t2 hours ago");
        assert_eq!(trimmed[0].name, "feature");
        assert!(!trimmed[0].current);
        assert_eq!(trimmed[0].when.as_deref(), Some("3 days ago"));
        assert_eq!(
            super::sanitize_remote("https://user:token@github.com/owner/repo.git").as_deref(),
            Some("https://github.com/owner/repo.git")
        );
        assert_eq!(
            super::sanitize_remote("git@github.com:owner/repo.git").as_deref(),
            Some("github.com:owner/repo.git")
        );
        assert!(super::sanitize_remote("file:///tmp/repo").is_none());
    }

    #[tokio::test]
    async fn repository_overview_and_diffs_match_real_changes() {
        let root = repo();
        std::fs::write(root.join("tracked.txt"), "one\ntwo\n").unwrap();
        std::fs::write(root.join("old name.txt"), "rename me\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "Initial commit"]);
        git(
            &root,
            &["remote", "add", "origin", "git@github.com:owner/repo.git"],
        );
        std::fs::write(root.join("tracked.txt"), "one\nchanged\n").unwrap();
        git(&root, &["add", "tracked.txt"]);
        std::fs::write(root.join("tracked.txt"), "one\nchanged\nextra\n").unwrap();
        std::fs::write(root.join("new file.txt"), "new\nfile\n").unwrap();
        std::fs::write(root.join("image.bin"), [0, 1, 2]).unwrap();
        git(&root, &["mv", "old name.txt", "renamed file.txt"]);
        git(&root, &["branch", "feature"]);
        let result = super::overview(Some(root.clone())).await.unwrap();
        assert!(result.repository);
        assert_eq!(result.github.as_deref(), Some("owner/repo"));
        assert!(result.path.is_some());
        assert!(result.upstream.is_none());
        assert_eq!(result.remotes.len(), 1);
        assert_eq!(result.remotes[0].name, "origin");
        let remote_url = result.remotes[0].url.as_deref().unwrap();
        assert!(
            matches!(
                remote_url,
                "https://github.com/owner/repo.git" | "github.com:owner/repo.git"
            ),
            "{remote_url}"
        );
        assert!(!remote_url.contains('@'), "{remote_url}");
        let current = result
            .branches
            .iter()
            .find(|branch| branch.current)
            .unwrap();
        assert_eq!(Some(current.name.clone()), result.branch);
        assert!(
            result
                .branches
                .iter()
                .any(|branch| branch.name == "feature" && !branch.current)
        );
        assert_eq!(result.files.len(), 4);
        let changed = result
            .files
            .iter()
            .find(|file| file.path == "tracked.txt")
            .unwrap();
        assert_eq!((changed.additions, changed.deletions), (Some(2), Some(1)));
        assert!(changed.staged);
        let new = result
            .files
            .iter()
            .find(|file| file.path == "new file.txt")
            .unwrap();
        assert_eq!((new.additions, new.deletions), (Some(2), Some(0)));
        let renamed = result
            .files
            .iter()
            .find(|file| file.path == "renamed file.txt")
            .unwrap();
        assert_eq!(renamed.old_path.as_deref(), Some("old name.txt"));
        assert!(
            super::diff(&root, "tracked.txt")
                .await
                .unwrap()
                .text
                .contains("+changed")
        );
        assert!(
            super::diff(&root, "new file.txt")
                .await
                .unwrap()
                .text
                .contains("new\nfile")
        );
        assert!(
            super::diff(&root, "image.bin")
                .await
                .unwrap()
                .text
                .contains("binary")
        );
        assert!(
            super::diff(&root, "renamed file.txt")
                .await
                .unwrap()
                .text
                .contains("rename from")
        );
        assert!(super::diff(&root, "../secret").await.is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn repository_without_a_commit_shows_staged_and_unstaged_changes() {
        let root = repo();
        std::fs::write(root.join("first.txt"), "first\n").unwrap();
        git(&root, &["add", "first.txt"]);
        std::fs::write(root.join("first.txt"), "first\nsecond\n").unwrap();
        let result = super::overview(Some(root.clone())).await.unwrap();
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].additions, Some(2));
        let diff = super::diff(&root, "first.txt").await.unwrap();
        assert!(diff.text.contains("+first"));
        assert!(diff.text.contains("+second"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_nested_project_does_not_expose_changes_outside_its_folder() {
        let root = repo();
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("inside.txt"), "inside\n").unwrap();
        std::fs::write(root.join("outside.txt"), "outside\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "Initial commit"]);
        std::fs::write(project.join("inside.txt"), "changed inside\n").unwrap();
        std::fs::write(root.join("outside.txt"), "changed outside\n").unwrap();
        let result = super::overview(Some(project.clone())).await.unwrap();
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].path, "project/inside.txt");
        assert!(super::diff(&project, "outside.txt").await.is_err());
        assert!(
            super::diff(&project, "project/inside.txt")
                .await
                .unwrap()
                .text
                .contains("changed inside")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn normal_folders_are_not_reported_as_repositories() {
        let root = scratch();
        assert!(
            !super::overview(Some(root.clone()))
                .await
                .unwrap()
                .repository
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
