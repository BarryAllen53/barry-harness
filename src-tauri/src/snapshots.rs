use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    process::Stdio,
    sync::OnceLock,
    time::Duration,
};

use sha2::{Digest, Sha256};
use tokio::{io::AsyncWriteExt, process::Command, sync::Mutex};

const MAX_NEW_FILES: usize = 20_000;
const MAX_NEW_BYTES: u64 = 512 * 1024 * 1024;
const GIT_LIMIT: Duration = Duration::from_secs(20);
const MAX_AGE: Duration = Duration::from_hours(30 * 24);
const ATTRIBUTES: &str = "* -text -filter -ident -working-tree-encoding\n";
const RUNS_COMMANDS: [&str; 18] = [
    "run_shell",
    "task_background",
    "terminal_send",
    "execute",
    "project_check",
    "regression_check",
    "verify_completion",
    "trace_execution",
    "test_run",
    "deps_update",
    "debugger_start",
    "debugger_step",
    "debugger_evaluate",
    "git_checkout",
    "git_stash",
    "git_pull",
    "benchmark_profile",
    "docker_run_in",
];

#[derive(Default)]
struct State {
    trees: HashMap<PathBuf, String>,
    skipped: BTreeSet<PathBuf>,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(Mutex::default)
}

fn base() -> PathBuf {
    let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
    base.join("BarryHarness").join("snapshots")
}

fn shadow(root: &Path) -> PathBuf {
    let name = root.to_string_lossy().to_lowercase();
    let digest = Sha256::digest(name.as_bytes());
    let mut short = [0; 8];
    short.copy_from_slice(&digest[..8]);
    base().join(format!("{:016x}", u64::from_be_bytes(short)))
}

pub(crate) struct Watch {
    session: String,
    index: usize,
    root: PathBuf,
    before: String,
}

impl Watch {
    pub(crate) async fn start(session: &str, root: &Path, tool: &str) -> Option<Self> {
        if !RUNS_COMMANDS.contains(&tool) {
            return None;
        }
        let index = crate::checkpoints::active(session)?;
        let before = tree(root).await?;
        Some(Self {
            session: session.to_owned(),
            index,
            root: root.to_path_buf(),
            before,
        })
    }

    pub(crate) async fn settle(self) {
        let Some(after) = tree(&self.root).await else {
            return;
        };
        if after == self.before {
            return;
        }
        let directory = shadow(&self.root);
        let listing = git(
            &directory,
            &self.root,
            &[
                "diff-tree",
                "-r",
                "-z",
                "--no-renames",
                "--name-status",
                &self.before,
                &after,
            ],
            &[],
        )
        .await;
        let changes = match listing {
            Ok(bytes) => changes(&bytes),
            Err(error) => {
                tracing::warn!(%error, "the files a command changed could not be listed");
                return;
            }
        };
        let mut files = Vec::new();
        for (added, path) in changes
            .into_iter()
            .take(crate::checkpoints::MAX_FILES_PER_TURN)
        {
            if added {
                files.push((path, None));
                continue;
            }
            let blob = format!("{}:{path}", self.before);
            match git(&directory, &self.root, &["cat-file", "blob", &blob], &[]).await {
                Ok(bytes) => files.push((path, Some(bytes))),
                Err(error) => {
                    tracing::warn!(%error, "an earlier version of a changed file was not found");
                }
            }
        }
        crate::checkpoints::adopt(&self.session, self.index, files);
    }
}

fn changes(listing: &[u8]) -> Vec<(bool, String)> {
    let mut parts = listing
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty());
    let mut found = Vec::new();
    while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
        if let Ok(path) = std::str::from_utf8(path) {
            found.push((status == b"A", path.to_owned()));
        }
    }
    found
}

async fn tree(root: &Path) -> Option<String> {
    let mut state = state().lock().await;
    if state.skipped.contains(root) {
        return None;
    }
    match build(root, state.trees.get(root)).await {
        Ok(tree) => {
            state.trees.insert(root.to_path_buf(), tree.clone());
            Some(tree)
        }
        Err(reason) => {
            tracing::info!(%reason, "commands in this project cannot be undone by a rewind");
            state.skipped.insert(root.to_path_buf());
            None
        }
    }
}

async fn build(root: &Path, known: Option<&String>) -> Result<String, String> {
    let directory = shadow(root);
    if !directory.join("HEAD").is_file() {
        prepare(root, &directory).await?;
    }
    let listing = git(
        &directory,
        root,
        &["ls-files", "-z", "-m", "-o", "-d", "--exclude-standard"],
        &[],
    )
    .await?;
    let root_path = root.to_path_buf();
    let changed = tokio::task::spawn_blocking(move || pick(&root_path, &listing))
        .await
        .map_err(|error| error.to_string())??;
    if changed.is_empty()
        && let Some(known) = known
    {
        return Ok(known.clone());
    }
    if !changed.is_empty() {
        git(
            &directory,
            root,
            &["update-index", "-z", "--add", "--remove", "--stdin"],
            &changed,
        )
        .await?;
    }
    let tree = git(&directory, root, &["write-tree"], &[]).await?;
    Ok(String::from_utf8_lossy(&tree).trim().to_owned())
}

fn pick(root: &Path, listing: &[u8]) -> Result<Vec<u8>, String> {
    let ignore = bh_tools::ignore_file::Ignore::load(root);
    let mut chosen = Vec::new();
    let mut seen = BTreeSet::new();
    let mut bytes = 0;
    for raw in listing.split(|byte| *byte == 0) {
        let Ok(name) = std::str::from_utf8(raw) else {
            continue;
        };
        if name.is_empty() || name.ends_with('/') || !seen.insert(name) {
            continue;
        }
        let path = root.join(name);
        if ignore.is_ignored(&path, false) {
            continue;
        }
        match std::fs::symlink_metadata(&path) {
            Ok(found) if !found.is_file() => continue,
            Ok(found) if found.len() > crate::checkpoints::MAX_FILE_BYTES => continue,
            Ok(found) => bytes += found.len(),
            Err(_) => {}
        }
        chosen.extend_from_slice(raw);
        chosen.push(0);
        if seen.len() > MAX_NEW_FILES || bytes > MAX_NEW_BYTES {
            return Err("the project has too many files to keep a copy of".to_owned());
        }
    }
    Ok(chosen)
}

async fn prepare(root: &Path, directory: &Path) -> Result<(), String> {
    std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    run(
        Command::new("git")
            .args(["init", "--quiet", "--bare"])
            .arg(directory),
        &[],
    )
    .await?;
    let info = directory.join("info");
    std::fs::create_dir_all(&info)
        .and_then(|()| std::fs::write(info.join("attributes"), ATTRIBUTES))
        .map_err(|error| error.to_string())?;
    let shared = run(
        Command::new("git").current_dir(root).args([
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
        ]),
        &[],
    )
    .await;
    if let Ok(shared) = shared {
        let objects = Path::new(String::from_utf8_lossy(&shared).trim()).join("objects");
        if objects.is_dir() {
            let line = format!("{}\n", objects.to_string_lossy().replace('\\', "/"));
            let _ = std::fs::write(directory.join("objects/info/alternates"), line);
        }
    }
    Ok(())
}

async fn git(
    directory: &Path,
    root: &Path,
    args: &[&str],
    input: &[u8],
) -> Result<Vec<u8>, String> {
    let mut command = Command::new("git");
    command
        .arg("--git-dir")
        .arg(directory)
        .arg("--work-tree")
        .arg(root)
        .args([
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.longpaths=true",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.bare=false",
        ])
        .args(args)
        .current_dir(root);
    run(&mut command, input).await
}

async fn run(command: &mut Command, input: &[u8]) -> Result<Vec<u8>, String> {
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        command.env_remove(name);
    }
    bh_process::quiet(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let work = async {
        let mut child = command.spawn().map_err(|error| error.to_string())?;
        let mut pipe = child.stdin.take().ok_or("git has no input")?;
        let feed = async move {
            let _ = pipe.write_all(input).await;
            drop(pipe);
        };
        let ((), output) = tokio::join!(feed, child.wait_with_output());
        let output = output.map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    };
    tokio::time::timeout(GIT_LIMIT, work)
        .await
        .map_err(|_| "git took too long".to_owned())?
}

pub(crate) fn prune() {
    for entry in std::fs::read_dir(base()).into_iter().flatten().flatten() {
        let directory = entry.path();
        let used = std::fs::metadata(directory.join("index")).and_then(|meta| meta.modified());
        let old = used.map_or(true, |used| used.elapsed().is_ok_and(|age| age > MAX_AGE));
        if old {
            let _ = std::fs::remove_dir_all(&directory);
            continue;
        }
        let mut command = std::process::Command::new("git");
        bh_process::quiet_std(&mut command);
        let _ = command
            .arg("--git-dir")
            .arg(&directory)
            .args(["prune", "--expire=1.day.ago"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::{Watch, changes, shadow};
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("bh-snapshot-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn a_listing_separates_new_files_from_changed_ones() {
        assert_eq!(
            changes(b"A\0new file.txt\0M\0a.txt\0D\0b.txt\0"),
            [
                (true, "new file.txt".to_owned()),
                (false, "a.txt".to_owned()),
                (false, "b.txt".to_owned()),
            ]
        );
    }

    #[tokio::test]
    async fn a_rewind_undoes_what_a_command_did_and_leaves_ignored_files_alone() {
        let root = scratch("undo");
        let session = format!("snapshot-{}", std::process::id());
        std::fs::write(root.join(".gitattributes"), "*.txt text eol=lf\n").unwrap();
        std::fs::write(root.join(".gitignore"), "build/\n").unwrap();
        std::fs::write(root.join("edited.txt"), "one\r\ntwo\r\n").unwrap();
        std::fs::write(root.join("deleted.txt"), "keep me").unwrap();
        std::fs::create_dir(root.join("build")).unwrap();
        std::fs::write(root.join("build/out.bin"), "old").unwrap();
        crate::checkpoints::begin(&session, 3);
        assert!(Watch::start(&session, &root, "read_file").await.is_none());
        let watch = Watch::start(&session, &root, "run_shell").await.unwrap();
        std::fs::write(root.join("edited.txt"), "changed").unwrap();
        std::fs::remove_file(root.join("deleted.txt")).unwrap();
        std::fs::write(root.join("created.txt"), "new").unwrap();
        std::fs::write(root.join("build/out.bin"), "new").unwrap();
        watch.settle().await;
        assert_eq!(crate::checkpoints::counts(&session).get(&3), Some(&3));
        assert_eq!(crate::checkpoints::restore(&session, &root, 3), 3);
        let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
        assert_eq!(read("edited.txt"), "one\r\ntwo\r\n");
        assert_eq!(read("deleted.txt"), "keep me");
        assert_eq!(read("build/out.bin"), "new");
        assert!(!root.join("created.txt").exists());
        crate::checkpoints::forget_session(&session);
        std::fs::remove_dir_all(shadow(&root)).ok();
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn a_command_that_changes_nothing_records_nothing() {
        let root = scratch("quiet");
        let session = format!("snapshot-quiet-{}", std::process::id());
        std::fs::write(root.join("a.txt"), "a").unwrap();
        crate::checkpoints::begin(&session, 1);
        let watch = Watch::start(&session, &root, "run_shell").await.unwrap();
        watch.settle().await;
        assert!(crate::checkpoints::counts(&session).is_empty());
        crate::checkpoints::forget_session(&session);
        std::fs::remove_dir_all(shadow(&root)).ok();
        std::fs::remove_dir_all(root).ok();
    }
}
